; Keeps a copy of this installer next to the app, so the app can put it on a Windows install USB.
; Also installs the PawnIO driver (CPU temperature, memory timings): the app downloads the pinned,
; hash-checked setup when run with --install-pawnio. Any failure only logs a line; it never fails the install.
; Tauri's template leaves the setup exe's company name blank, so name the publisher here.
VIAddVersionKey "CompanyName" "ktzsol"
!macro NSIS_HOOK_POSTINSTALL
  CopyFiles /SILENT "$EXEPATH" "$INSTDIR\Optimizer-setup.exe"
  DetailPrint "Installing the PawnIO driver (used for CPU temperature and memory timings)..."
  nsExec::Exec '"$INSTDIR\${MAINBINARYNAME}.exe" --install-pawnio'
  Pop $0
  ${If} $0 == 0
    DetailPrint "PawnIO driver is installed."
  ${ElseIf} $0 == 3010
    DetailPrint "PawnIO driver installed; restart Windows to finish."
  ${ElseIf} $0 == 2
    DetailPrint "PawnIO driver skipped: it couldn't be downloaded. Optimizer works without it."
  ${Else}
    DetailPrint "PawnIO driver setup didn't finish (code $0). Optimizer works without it."
  ${EndIf}
!macroend
!macro NSIS_HOOK_PREUNINSTALL
  ; PawnIO is deliberately left installed: other tools use it.
  Delete "$INSTDIR\Optimizer-setup.exe"
!macroend
