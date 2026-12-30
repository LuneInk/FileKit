; Keep the installation marker with the tracked Tauri NSIS packaging sources.
; Portable and archive distributions do not run these hooks and remain manual-update builds.
!macro NSIS_HOOK_POSTINSTALL
  Push $0
  ClearErrors
  FileOpen $0 "$INSTDIR\.file-toolbox-tauri-installed" w
  ${IfNot} ${Errors}
    FileWrite $0 "FileKit installer$\r$\n"
    FileClose $0
  ${EndIf}
  Pop $0
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  Delete "$INSTDIR\.file-toolbox-tauri-installed"
!macroend
