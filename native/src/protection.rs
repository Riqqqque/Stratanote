use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    },
};

const FORMAT: &str = "stratanote-dpapi-v1:";
const INVALID: &str = "Invalid protected value";

fn dpapi(bytes: &[u8], encrypt: bool) -> Result<Vec<u8>, String> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes
            .len()
            .try_into()
            .map_err(|_| "Value too large for DPAPI")?,
        pbData: bytes.as_ptr().cast_mut(),
    };
    // Domain separation, not a key. Windows binds protection to the current user.
    let entropy = CRYPT_INTEGER_BLOB {
        cbData: FORMAT.len() as u32,
        pbData: FORMAT.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    // The input and entropy buffers remain live throughout this synchronous call.
    let ok = unsafe {
        if encrypt {
            CryptProtectData(
                &input,
                null(),
                &entropy,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                &entropy,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
    };
    if ok == 0 {
        return Err(format!(
            "Windows data protection failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    if output.pbData.is_null() {
        return if output.cbData == 0 {
            Ok(Vec::new())
        } else {
            Err(INVALID.into())
        };
    }
    // DPAPI returns cbData initialized bytes allocated with LocalAlloc.
    unsafe {
        let data = std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize);
        let owned = data.to_vec();
        if !encrypt {
            for byte in data {
                std::ptr::write_volatile(byte, 0);
            }
        }
        LocalFree(output.pbData.cast());
        Ok(owned)
    }
}

pub fn protect(text: String) -> Result<String, String> {
    let mut payload = text.into_bytes();
    // Terminate the payload so even an empty string has a nonempty DPAPI input.
    payload.push(0);
    let bytes = dpapi(&payload, true)?;
    const HEX: &[u8] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(FORMAT.len() + bytes.len() * 2);
    encoded.push_str(FORMAT);
    for byte in bytes {
        encoded.push(HEX[(byte >> 4) as usize] as char);
        encoded.push(HEX[(byte & 15) as usize] as char);
    }
    Ok(encoded)
}

pub fn unprotect(text: String) -> Result<String, String> {
    let hex = text.strip_prefix(FORMAT).ok_or(INVALID)?;
    if hex.is_empty() || hex.len() % 2 != 0 || !hex.bytes().all(|v| v.is_ascii_hexdigit()) {
        return Err(INVALID.into());
    }
    let bytes = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).map_err(|_| INVALID))
        .collect::<Result<Vec<_>, _>>()?;
    let mut payload = dpapi(&bytes, false)?;
    if payload.pop() != Some(0) {
        return Err(INVALID.into());
    }
    String::from_utf8(payload).map_err(|_| INVALID.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_user_round_trip() {
        for sample in ["", "test token", "A\0B\n\u{1f30a}"] {
            let encoded = protect(sample.into()).unwrap();
            assert!(encoded.starts_with(FORMAT));
            assert_eq!(unprotect(encoded).unwrap(), sample);
        }
    }

    #[test]
    fn reject_malformed_values() {
        for sample in [
            "",
            FORMAT,
            "stratanote-dpapi-v1:f",
            "stratanote-dpapi-v1:zz",
            "stratanote-dpapi-v1:00",
        ] {
            assert!(unprotect(sample.into()).is_err());
        }
    }
}
