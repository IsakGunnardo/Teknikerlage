; Programmet hette "Tekniker" till och med 0.4.6. För Windows är ett nytt namn ett nytt program, så det
; gamla ligger annars kvar bredvid. Här tas det bort, och genvägar och "Starta med datorn" flyttas över.
; Gudstjänster, sånger och inställningar ligger i en egen mapp (identifier) och rörs inte.
!define GAMMAL_NYCKEL "Software\Microsoft\Windows\CurrentVersion\Uninstall\Tekniker"
!define START_NYCKEL "Software\Microsoft\Windows\CurrentVersion\Run"

!macro NSIS_HOOK_PREINSTALL
  ReadRegStr $R0 HKCU "${GAMMAL_NYCKEL}" "UninstallString"
  ${If} $R0 != ""
    StrCpy $R0 $R0 -1 1
    ${GetParent} $R0 $R1
    ; Kör det gamla programmet (eller dess motor) fortfarande går filerna inte att ta bort.
    nsExec::Exec `powershell -NoProfile -NonInteractive -Command "Get-Process | Where-Object { $$_.Path -like '$R1\*' -and $$_.Name -ne 'uninstall' } | Stop-Process -Force"`
    Pop $R2
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ReadRegStr $R0 HKCU "${GAMMAL_NYCKEL}" "UninstallString"
  ${If} $R0 != ""
    StrCpy $R0 $R0 -1 1
    ${GetParent} $R0 $R1
    ${If} $R1 != $INSTDIR
      ; En uppdatering skapar annars inga genvägar.
      CreateShortcut "$SMPROGRAMS\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
      ${If} ${FileExists} "$DESKTOP\Tekniker.lnk"
        CreateShortcut "$DESKTOP\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
      ${EndIf}
      ReadRegStr $R2 HKCU "${START_NYCKEL}" "Tekniker"
      ${If} $R2 != ""
        WriteRegStr HKCU "${START_NYCKEL}" "${PRODUCTNAME}" '"$INSTDIR\${MAINBINARYNAME}.exe"'
      ${EndIf}
      ; Tyst avinstallation: tar bort programfilerna och genvägarna men aldrig användarens data.
      ExecWait '"$R0" /S _?=$R1'
      Delete "$R0"
      RMDir "$R1"
      Delete "$SMPROGRAMS\Tekniker.lnk"
      Delete "$DESKTOP\Tekniker.lnk"
      DeleteRegValue HKCU "${START_NYCKEL}" "Tekniker"
    ${EndIf}
  ${EndIf}
!macroend
