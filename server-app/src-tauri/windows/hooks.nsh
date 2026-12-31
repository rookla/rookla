; The web client's file names carry a content hash, so an update installed over
; an older version would leave that version's files behind, and the uninstaller
; only knows the files of its own version. Remove the old web client first, once
; the app is closed (the template only checks that after this hook).
!macro NSIS_HOOK_PREINSTALL
  !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"
  RMDir /r "$INSTDIR\sidecars\web"
!macroend

; Windows Firewall rules for the server app (the installer runs elevated).
; The app runs the HTTPS front (TCP) and finds the router via UPnP (UDP
; replies); LiveKit carries voice media.
!macro NSIS_HOOK_POSTINSTALL
  nsExec::Exec 'netsh advfirewall firewall delete rule name="Rookla Server"'
  nsExec::Exec 'netsh advfirewall firewall delete rule name="Rookla Server voice"'
  nsExec::Exec 'netsh advfirewall firewall add rule name="Rookla Server" dir=in action=allow program="$INSTDIR\rookla-server-app.exe" enable=yes profile=any'
  nsExec::Exec 'netsh advfirewall firewall add rule name="Rookla Server voice" dir=in action=allow program="$INSTDIR\sidecars\livekit\livekit-server.exe" enable=yes profile=any'
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  nsExec::Exec 'netsh advfirewall firewall delete rule name="Rookla Server"'
  nsExec::Exec 'netsh advfirewall firewall delete rule name="Rookla Server voice"'
!macroend

; Whatever earlier versions left in sidecars (it only holds files from the
; installer; the server's data lives elsewhere).
!macro NSIS_HOOK_POSTUNINSTALL
  RMDir /r "$INSTDIR\sidecars"
  RMDir "$INSTDIR"
!macroend
