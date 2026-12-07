; TinyThing's additions to Tauri's NSIS installer: `installerHooks` in
; tauri.release.conf.json.

; Uninstalling ends start at login: it deletes the Run value the autostart
; plugin writes (named after the product) and the Task Manager's approval of
; it. Tauri's template deletes the Run value as well; this keeps it explicit
; and clears the approval too. An update (/UPDATE) runs the old version's
; uninstaller first and must keep both, so start at login survives it.
!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "${PRODUCTNAME}"
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run" "${PRODUCTNAME}"
  ${EndIf}
!macroend
