; The dock (soupdock.exe) is a bundled sidecar, not the Tauri main binary, so the
; installer stops and starts it itself.
!include "${__FILEDIR__}\taskbar.nsh"

; Quits the dock, gives the Windows taskbar back and waits for every
; soupdock.exe (dock and watchdog) to exit, so its file can be replaced.
!macro MUELLE_STOP_DOCK
  ${If} ${FileExists} "$INSTDIR\soupdock.exe"
    ExecWait '"$INSTDIR\soupdock.exe" --quit'
  ${EndIf}
  StrCpy $MuelleDockStopped 0
  StrCpy $R8 0
  ${Do}
    nsis_tauri_utils::FindProcessCurrentUser "soupdock.exe"
    Pop $R9
    ${If} $R9 <> 0
      StrCpy $MuelleDockStopped 1
      ${Break}
    ${EndIf}
    ${If} $R8 >= 50
      ; Still running after 5 s: force it, then verify it really stopped.
      nsis_tauri_utils::KillProcessCurrentUser "soupdock.exe"
      Pop $R9
      Sleep 300
      nsis_tauri_utils::FindProcessCurrentUser "soupdock.exe"
      Pop $R9
      ${If} $R9 <> 0
        StrCpy $MuelleDockStopped 1
      ${EndIf}
      ${Break}
    ${EndIf}
    Sleep 100
    IntOp $R8 $R8 + 1
  ${Loop}
  StrCpy $MuelleTaskbarRestored 0
  ${If} $MuelleDockStopped = 1
    !insertmacro MUELLE_RESTORE_TASKBAR
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREINSTALL
  !insertmacro MUELLE_STOP_DOCK
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ; Updates keep whatever the user chose in Settings.
  ${If} $UpdateMode <> 1
    ExecWait '"$INSTDIR\soupdock.exe" --autostart on'
  ${EndIf}
  ; Unelevated, even if the installer was run as administrator.
  nsis_tauri_utils::RunAsUser "$INSTDIR\soupdock.exe" ""
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro MUELLE_STOP_DOCK
  ${If} $MuelleTaskbarRestored <> 1
    SetErrorLevel 2
    Abort "Windows taskbar restoration could not be verified. Uninstall stopped before removing SoupDock or recovery data. Retry when Explorer is responding."
  ${EndIf}
  ; Removes the logon task (and an older Run entry), which would otherwise
  ; keep pointing at the deleted soupdock.exe. Updates keep it.
  ${If} $UpdateMode <> 1
  ${AndIf} ${FileExists} "$INSTDIR\soupdock.exe"
    ExecWait '"$INSTDIR\soupdock.exe" --autostart off'
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
    SetShellVarContext current
    ; Never erase a recovery record unless restoration has been confirmed.
    ${If} $MuelleTaskbarRestored = 1
      RmDir /r "$LOCALAPPDATA\SoupDock"
    ${EndIf}
    ; Where SoupDock remembers that it starts with Windows.
    DeleteRegKey HKCU "Software\Muelle"
    ${If} $DeleteAppDataCheckboxState = 1
      RmDir /r "$APPDATA\SoupDock"
    ${EndIf}
  ${EndIf}
!macroend
