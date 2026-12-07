; TinyThing's additions to Tauri's NSIS installer: `installerHooks` in
; tauri.release.conf.json.

; Uninstalling ends start at login and deletes what the Tray app's own updates
; left. Tauri's template (2.12.6) already deletes the Run value the autostart
; plugin writes (named after the product); this deletes the Task Manager's
; approval of it, and the self-update folder (a downloaded update and the
; record of the last install, `src/self_update/pending.rs`).
;
; An update the Tray app installs itself (/UPDATE) does not run the old
; version's uninstaller, so this hook does not run then and start at login
; stays. A newer installer run by hand does run it, without /UPDATE: the Run
; value goes, and the Tray app writes it again at its next start from its
; settings (ticket 16 P2). The guard keeps an uninstall in update mode, should
; a template run one, from ending start at login.
!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run" "${PRODUCTNAME}"
    RMDir /r "$LOCALAPPDATA\${BUNDLEID}\self-update"
  ${EndIf}
!macroend
