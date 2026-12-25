; Extendo's additions to the installer.
!macro NSIS_HOOK_PREINSTALL
  !if "${ARCH}" != "arm64"
    ${If} ${IsNativeARM64}
      MessageBox MB_OK|MB_ICONSTOP "This PC has an ARM processor. Please download the ARM64 version of Extendo." /SD IDOK
      Abort
    ${EndIf}
  !endif
  !if "${ARCH}" == "x86"
    ${If} ${RunningX64}
      MessageBox MB_OK|MB_ICONSTOP "This is 64-bit Windows. Please download the 64-bit (x64) version of Extendo; only that one can create extra monitors." /SD IDOK
      Abort
    ${EndIf}
  !endif
!macroend

!macro NSIS_HOOK_POSTINSTALL
  DetailPrint "Setting up the display driver and firewall..."
  nsExec::ExecToLog '"$INSTDIR\${MAINBINARYNAME}.exe" --setup'
  Pop $0
  ${If} $0 == 3
    SetRebootFlag true
    MessageBox MB_OK|MB_ICONINFORMATION "Please restart Windows once to finish setting up the display driver." /SD IDOK
  ${ElseIf} $0 != 0
  ${AndIf} $0 != 4
    MessageBox MB_OK|MB_ICONEXCLAMATION "Extendo is installed, but its display driver is not ($0). You can try again from inside the app.$\n$\nDetails: C:\ProgramData\Extendo\setup.log" /SD IDOK
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ; Updates run the old uninstaller too; the driver stays for those.
  ${If} $UpdateMode <> 1
    nsExec::ExecToLog '"$INSTDIR\${MAINBINARYNAME}.exe" --unsetup'
    Pop $0
  ${EndIf}
!macroend
