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
