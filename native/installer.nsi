; Build from the staged native files with makensis /DVERSION=x.y.z /DST=target\stage installer.nsi
Unicode true
RequestExecutionLevel user
ManifestDPIAware true
SetCompressor /SOLID lzma
!include "LogicLib.nsh"
!include "FileFunc.nsh"
!include "WordFunc.nsh"
!include "x64.nsh"

!ifndef VERSION
  !error "Pass /DVERSION=x.y.z"
!endif
; The NSIS /D switch consumes the D in /DST.
!ifdef ST
  !define SOURCE "${ST}"
!else ifdef DST
  !define SOURCE "${DST}"
!else ifdef STAGE_DIR
  !define SOURCE "${STAGE_DIR}"
!else
  !define SOURCE "target\stage"
!endif
!if /FileExists "${SOURCE}\Stratanote.exe"
  !define PAYLOAD "${SOURCE}"
!else if /FileExists "..\${SOURCE}\Stratanote.exe"
  !define PAYLOAD "..\${SOURCE}"
!else
  !define PAYLOAD "${SOURCE}"
!endif

!define APPID "app.stratanote.desktop"
!define UNINSTALL "Software\Microsoft\Windows\CurrentVersion\Uninstall\Stratanote"
!define WORK "$INSTDIR\.stratanote-setup"
Name "Stratanote"
Caption "Stratanote ${VERSION}"
OutFile "target\release\Stratanote-${VERSION}-x64-setup.exe"
InstallDir "$LOCALAPPDATA\Stratanote"
Icon "..\src-tauri\icons\icon.ico"
UninstallIcon "..\src-tauri\icons\icon.ico"
VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "Stratanote"
VIAddVersionKey "FileDescription" "Stratanote Setup"
VIAddVersionKey "CompanyName" "Rique"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "Rique"
Page instfiles
UninstPage uninstConfirm
UninstPage instfiles
Var RestartApp
Var PriorVersion
Var Updating

!macro Fail message
  MessageBox MB_OK|MB_ICONSTOP "${message}" /SD IDOK
  SetErrorLevel 2
  Quit
!macroend

!macro CheckFolder path
  System::Call 'kernel32::GetFileAttributesW(w "${path}") i .r5'
  ${If} $5 != -1
    IntOp $5 $5 & 0x400
    ${If} $5 != 0
      !insertmacro Fail "Choose a regular installation folder without links or junctions."
    ${EndIf}
  ${EndIf}
!macroend

!macro Init
  SetShellVarContext current
  ${IfNot} ${RunningX64}
    !insertmacro Fail "Stratanote requires 64-bit Windows."
  ${EndIf}
  SetRegView 64
  System::Call 'kernel32::CreateMutexW(p 0, i 0, w "Local\${APPID}.setup") p .r0 ?e'
  Pop $1
  ${If} $0 == 0
  ${OrIf} $1 == 183
    !insertmacro Fail "Another Stratanote setup is running."
  ${EndIf}
  ReadRegStr $PriorVersion HKCU "${UNINSTALL}" "DisplayVersion"
  ReadRegStr $2 HKCU "${UNINSTALL}" "InstallLocation"
  StrCpy $3 $2 1
  ${If} $3 == '"'
    StrCpy $2 $2 -1 1
  ${EndIf}
  ${If} $PriorVersion != ""
    ReadRegStr $3 HKCU "${UNINSTALL}" "MainBinaryName"
    ReadRegStr $4 HKCU "${UNINSTALL}" "DisplayName"
    ${If} $2 == ""
    ${OrIf} $3 != "Stratanote.exe"
    ${OrIf} $4 != "Stratanote"
      !insertmacro Fail "Cannot identify the installed Stratanote package."
    ${EndIf}
  ${EndIf}
!macroend

Function .onInit
  !insertmacro Init
  ; Honor the location recorded by earlier current-user NSIS builds.
  ${If} $2 != ""
    StrCpy $INSTDIR $2
  ${EndIf}
  ${GetParameters} $0
  ClearErrors
  ${GetOptions} $0 "/P" $1
  ${IfNot} ${Errors}
    SetSilent silent
  ${EndIf}
  ClearErrors
  ${GetOptions} $0 "/R" $1
  ${IfNot} ${Errors}
    StrCpy $RestartApp 1
  ${EndIf}
  ClearErrors
  ${GetOptions} $0 "/UPDATE" $1
  ${IfNot} ${Errors}
    StrCpy $Updating 1
  ${EndIf}
  ${If} $PriorVersion != ""
    ${VersionCompare} "$PriorVersion" "${VERSION}" $0
    ${If} $0 == 1
      !insertmacro Fail "A newer version of Stratanote is already installed."
    ${ElseIf} $0 == 0
    ${AndIf} $Updating == 1
      ; A different instance already installed the same update.
      Quit
    ${EndIf}
  ${EndIf}
FunctionEnd

Function un.onInit
  !insertmacro Init
  ${If} $2 != $INSTDIR
  ${OrIf} $PriorVersion != "${VERSION}"
    !insertmacro Fail "Use the current uninstaller from Windows Settings."
  ${EndIf}
FunctionEnd

!macro CheckFolders
  !insertmacro CheckFolder "$INSTDIR"
  !insertmacro CheckFolder "$INSTDIR\fonts"
  !insertmacro CheckFolder "$INSTDIR\licenses"
  !insertmacro CheckFolder "$INSTDIR\sharing"
  !insertmacro CheckFolder "${WORK}"
!macroend

; No process termination. Give a closing app time to finish releasing the executable.
!macro WaitForExit
  ${If} ${FileExists} "$INSTDIR\Stratanote.exe"
    StrCpy $0 120
    ${Do}
      System::Call 'kernel32::CreateFileW(w "$INSTDIR\Stratanote.exe", i 0xC0000000, i 0, p 0, i 3, i 0, p 0) p .r1'
      ${If} $1 != -1
        System::Call 'kernel32::CloseHandle(p r1)'
        ${ExitDo}
      ${EndIf}
      IntOp $0 $0 - 1
      ${If} $0 == 0
        !insertmacro Fail "Close all Stratanote windows and run setup again."
      ${EndIf}
      Sleep 250
    ${Loop}
  ${EndIf}
!macroend

; Only this list belongs to the installer. Settings, vaults and unknown files are left alone.
!macro EachFile action
  !insertmacro ${action} "fonts\Inter.ttf" "Inter.ttf"
  !insertmacro ${action} "licenses\Inter.txt" "Inter.txt"
  !insertmacro ${action} "licenses\ThirdParty.txt" "ThirdParty.txt"
  !insertmacro ${action} "sharing\mcp.mjs" "mcp.mjs"
  !insertmacro ${action} "Stratanote.exe" "Stratanote.exe"
  !insertmacro ${action} "uninstall.exe" "uninstall.exe"
!macroend

!macro CheckFree dest name
  ${If} ${FileExists} "$INSTDIR\${dest}"
    !insertmacro Fail "An existing file occupies the Stratanote installation path."
  ${EndIf}
!macroend

!macro Swap dest name
  ClearErrors
  ${If} ${FileExists} "$INSTDIR\${dest}"
    Rename "$INSTDIR\${dest}" "${WORK}\old-${name}"
    IfErrors rollback
  ${EndIf}
  Rename "${WORK}\new-${name}" "$INSTDIR\${dest}"
  IfErrors rollback
!macroend

!macro Restore dest name
  ClearErrors
  ${IfNot} ${FileExists} "${WORK}\new-${name}"
    Rename "$INSTDIR\${dest}" "${WORK}\new-${name}"
    IfErrors recovery_failed
  ${EndIf}
  ${If} ${FileExists} "${WORK}\old-${name}"
    Rename "${WORK}\old-${name}" "$INSTDIR\${dest}"
    IfErrors recovery_failed
  ${EndIf}
!macroend

!macro Clean dest name
  Delete "${WORK}\new-${name}"
  Delete "${WORK}\old-${name}"
!macroend

Function Recover
  ReadRegStr $0 HKCU "${UNINSTALL}" "StratanoteSetup"
  ${If} $0 == "swapping"
    !insertmacro EachFile Restore
    WriteRegStr HKCU "${UNINSTALL}" "StratanoteSetup" "preparing"
    IfErrors recovery_failed
  ${EndIf}
  ${If} $0 == "swapping"
  ${OrIf} $0 == "preparing"
  ${OrIf} $0 == "complete"
    !insertmacro EachFile Clean
    RMDir "${WORK}"
    ${IfNot} ${FileExists} "${WORK}\*.*"
      DeleteRegValue HKCU "${UNINSTALL}" "StratanoteSetup"
    ${EndIf}
  ${EndIf}
  Return
  recovery_failed:
    !insertmacro Fail "Cannot restore the previous version yet. Close Stratanote and rerun this installer."
FunctionEnd

Section "Stratanote"
  !insertmacro CheckFolders
  !insertmacro WaitForExit
  Call Recover
  ${If} ${FileExists} "${WORK}\*.*"
    !insertmacro Fail "The setup folder is in use. Close other programs and retry."
  ${EndIf}
  ${If} $PriorVersion == ""
    !insertmacro EachFile CheckFree
  ${Else}
    ; Older packages did not own the runtime font path.
    ReadRegStr $0 HKCU "${UNINSTALL}" "AppUserModelID"
    ${If} $0 != "${APPID}"
      !insertmacro CheckFree "fonts\Inter.ttf" "Inter.ttf"
    ${EndIf}
  ${EndIf}

  ; Extract everything first. Keep old files on the same volume until all renames succeed.
  ClearErrors
  CreateDirectory "$INSTDIR\fonts"
  CreateDirectory "$INSTDIR\licenses"
  CreateDirectory "$INSTDIR\sharing"
  SetOutPath "${WORK}"
  IfErrors failed
  WriteRegStr HKCU "${UNINSTALL}" "InstallLocation" '"$INSTDIR"'
  WriteRegStr HKCU "${UNINSTALL}" "StratanoteSetup" "preparing"
  IfErrors failed
  File "/oname=new-Inter.ttf" "${PAYLOAD}\fonts\Inter.ttf"
  File "/oname=new-Inter.txt" "${PAYLOAD}\licenses\Inter.txt"
  File "/oname=new-ThirdParty.txt" "${PAYLOAD}\licenses\ThirdParty.txt"
  File "/oname=new-mcp.mjs" "${PAYLOAD}\sharing\mcp.mjs"
  File "/oname=new-Stratanote.exe" "${PAYLOAD}\Stratanote.exe"
  WriteUninstaller "${WORK}\new-uninstall.exe"
  IfErrors failed
  SetOutPath "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL}" "StratanoteSetup" "swapping"
  IfErrors failed
  !insertmacro EachFile Swap
  WriteRegStr HKCU "${UNINSTALL}" "DisplayName" "Stratanote"
  WriteRegStr HKCU "${UNINSTALL}" "Publisher" "Rique"
  WriteRegStr HKCU "${UNINSTALL}" "AppUserModelID" "${APPID}"
  WriteRegStr HKCU "${UNINSTALL}" "MainBinaryName" "Stratanote.exe"
  WriteRegStr HKCU "${UNINSTALL}" "DisplayIcon" '"$INSTDIR\Stratanote.exe"'
  WriteRegStr HKCU "${UNINSTALL}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNINSTALL}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINSTALL}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL}" "NoRepair" 1
  IfErrors rollback
  WriteRegStr HKCU "${UNINSTALL}" "StratanoteSetup" "complete"
  IfErrors rollback
  WriteRegStr HKCU "${UNINSTALL}" "DisplayVersion" "${VERSION}"
  IfErrors failed
  ; Existing desktop and Start shortcuts already point at the same executable.
  ${IfNot} ${FileExists} "$SMPROGRAMS\Stratanote.lnk"
    ClearErrors
    CreateShortcut "$SMPROGRAMS\Stratanote.lnk" "$INSTDIR\Stratanote.exe" "" "$INSTDIR\Stratanote.exe"
    ${IfNot} ${Errors}
      WriteRegStr HKCU "${UNINSTALL}" "StartShortcut" "created"
    ${EndIf}
  ${EndIf}
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
  Call Recover
  ${If} $RestartApp == 1
    Exec '"$INSTDIR\Stratanote.exe"'
  ${EndIf}
  Goto done

  rollback:
    Call Recover
  failed:
    !insertmacro Fail "Setup could not finish. Check disk space and permissions, close Stratanote and rerun setup."
  done:
SectionEnd

!macro Remove dest name
  ClearErrors
  Delete "$INSTDIR\${dest}"
  IfErrors removal_failed
!macroend

Section "Uninstall"
  !insertmacro CheckFolders
  !insertmacro WaitForExit
  ReadRegStr $0 HKCU "${UNINSTALL}" "StratanoteSetup"
  ${If} $0 != ""
    !insertmacro Fail "Run setup again to finish the interrupted update before uninstalling."
  ${EndIf}
  !insertmacro EachFile Remove
  ReadRegStr $0 HKCU "${UNINSTALL}" "StartShortcut"
  ${If} $0 == "created"
    Delete "$SMPROGRAMS\Stratanote.lnk"
  ${EndIf}
  DeleteRegKey HKCU "${UNINSTALL}"
  RMDir "$INSTDIR\fonts"
  RMDir "$INSTDIR\licenses"
  RMDir "$INSTDIR\sharing"
  RMDir "$INSTDIR"
  Goto removed
  removal_failed:
    !insertmacro Fail "Could not remove all package files. Close Stratanote and retry."
  removed:
SectionEnd
