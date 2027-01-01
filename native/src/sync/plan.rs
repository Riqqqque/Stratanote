use crate::storage::{valid_note_name, Change, Note};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) type Local = BTreeMap<String, String>;
pub(super) type Baseline = BTreeMap<String, Mark>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Mark {
    rev: u64,
    hash: Option<String>,
}

pub(super) fn fingerprint(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Revision {
    pub path: String,
    // Absence of the field is a protocol error. Only an explicit null means deletion.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub text: Option<String>,
    pub rev: u64,
    #[serde(default, skip_serializing)]
    pub born: Option<u64>,
}

impl Revision {
    pub(super) fn mark(&self) -> Mark {
        Mark {
            rev: self.rev,
            hash: self.text.as_deref().map(fingerprint),
        }
    }
}

#[derive(Deserialize)]
pub(super) struct Snapshot {
    pub id: String,
    pub kind: String,
    pub notes: Vec<Revision>,
    pub cursor: Option<String>,
}

impl Snapshot {
    pub fn check(&self, expected: Option<&str>) -> Result<(), String> {
        if self.kind != "owner" || self.id.is_empty() || expected.is_some_and(|id| self.id != id) {
            return Err(
                "The server or owner has changed. Check your server before reconnecting.".into(),
            );
        }
        let mut seen = HashSet::new();
        for n in &self.notes {
            if !valid_note_name(&n.path)
                || !seen.insert(n.path.to_lowercase())
                || !(1..=9_007_199_254_740_991).contains(&n.rev)
                || n.born.is_some_and(|first| !(1..=n.rev).contains(&first))
            {
                return Err("Invalid or duplicate note from the sync server.".into());
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Review {
    pub local: Option<String>,
    pub remote: Revision,
}

pub(super) struct Decision {
    pub item: Review,
    pub use_local: bool,
}

#[derive(Default)]
pub(super) struct Plan {
    pub push: Vec<Revision>,
    pub pull: Vec<Change>,
    pub review: Vec<Review>,
    pub next: Baseline,
    pub copied: bool,
}

impl Plan {
    // Retain only metadata for acknowledged uploads. A successful status alone
    // cannot advance the shared baseline.
    pub fn acknowledge(
        &mut self,
        range: std::ops::Range<usize>,
        saved: Snapshot,
    ) -> Result<(), String> {
        let results: BTreeMap<_, _> = saved.notes.iter().map(|n| (&n.path, n)).collect();
        for sent in &self.push[range] {
            let Some(n) = results.get(&sent.path) else {
                return Err(format!("The server did not confirm {}.", sent.path));
            };
            if n.rev != sent.rev + 1 || n.text != sent.text {
                return Err(format!("Unexpected server revision for {}.", sent.path));
            }
            self.next.insert(sent.path.clone(), n.mark());
        }
        Ok(())
    }

    fn receive(&mut self, n: Revision, before: Option<String>, mark: Mark) {
        self.next.insert(n.path.clone(), mark);
        self.pull.push(Change {
            path: n.path,
            before,
            after: n.text,
        });
    }
}

pub(super) fn local_notes(notes: Vec<Note>) -> Local {
    notes.into_iter().map(|n| (n.path, n.text)).collect()
}

// A missing file is never consent to delete the other copy. The last common
// revision also disambiguates an offline edit from a restored, reused path.
pub(super) fn reconcile(
    mut local: Local,
    remote: Snapshot,
    base: &Baseline,
    decision: Option<Decision>,
) -> Result<Plan, String> {
    let mut names = HashSet::new();
    for path in local.keys() {
        if !valid_note_name(path) || !names.insert(path.to_lowercase()) {
            return Err(format!("Invalid or duplicate local note at {path}."));
        }
    }
    for n in &remote.notes {
        if !names.insert(n.path.to_lowercase()) && !local.contains_key(&n.path) {
            return Err(format!(
                "Case conflict. Match the capitalization of {} before syncing.",
                n.path
            ));
        }
    }
    let history = |path: &str| {
        format!(
            "Missing or changed server history for {path}. Check the server before reconnecting."
        )
    };
    let stale = "The note changed during review. Refresh and compare again.";
    let mut resolved = false;
    let mut plan = Plan::default();
    let mut known = 0;
    for n in remote.notes {
        let last = base.get(&n.path);
        let mark = n.mark();
        if let Some(previous) = last {
            known += 1;
            if mark.rev < previous.rev || (mark.rev == previous.rev && previous.hash != mark.hash) {
                return Err(history(&n.path));
            }
        }
        let here = local.remove(&n.path);
        if here == n.text {
            plan.next.insert(n.path, mark);
            continue;
        }
        if last.is_none() && here.is_none() {
            plan.receive(n, here, mark);
            continue;
        }
        if let (Some(previous), Some(local_text), Some(_)) = (last, &here, &n.text) {
            if n.born.unwrap_or(1) <= previous.rev {
                if mark.hash == previous.hash {
                    plan.push.push(Revision {
                        text: here,
                        born: None,
                        ..n
                    });
                    continue;
                }
                if Some(fingerprint(local_text)) == previous.hash {
                    plan.receive(n, here, mark);
                    continue;
                }
            }
        }
        let Some(choice) = decision
            .as_ref()
            .filter(|item| item.item.remote.path == n.path)
        else {
            if let Some(last) = last {
                plan.next.insert(n.path.clone(), last.clone());
            }
            plan.review.push(Review {
                local: here,
                remote: n,
            });
            continue;
        };
        if choice.item.local != here || choice.item.remote != n {
            return Err(stale.into());
        }
        resolved = true;
        if choice.use_local {
            plan.push.push(Revision {
                text: here,
                born: None,
                ..n
            });
        } else {
            if let (Some(text), Some(_)) = (&here, &n.text) {
                let stem = &n.path[..n.path.len() - 3];
                let millis = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis();
                let copy = format!("{stem} (local copy {millis}).md");
                if !names.insert(copy.to_lowercase()) {
                    return Err("The copy path is already in use. Retry.".into());
                }
                plan.pull.push(Change {
                    path: copy,
                    before: None,
                    after: Some(text.clone()),
                });
                plan.copied = true;
            }
            plan.receive(n, here, mark);
        }
    }
    if known != base.len() {
        return Err(
            "The server is missing note history. Check the server before reconnecting.".into(),
        );
    }
    if decision.is_some() && !resolved {
        return Err(stale.into());
    }
    plan.push
        .extend(local.into_iter().map(|(path, text)| Revision {
            path,
            text: Some(text),
            rev: 0,
            born: None,
        }));
    Ok(plan)
}
