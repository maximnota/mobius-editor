Unicode true
!include "MUI2.nsh"
!include "x64.nsh"

Name "{name}"
OutFile "{setup}"
; the player's own programs folder: no administrator needed, and only this game's files in it
InstallDir "$LOCALAPPDATA\Programs\{name}"
RequestExecutionLevel user
SetCompressor /SOLID lzma
BrandingText "{name}"

!define MUI_ABORTWARNING
!define MUI_WELCOMEPAGE_TEXT "This will install {name} on this computer.$\r$\n$\r$\nYour progress is kept separately, so it stays if you uninstall or reinstall the game."
!define MUI_FINISHPAGE_RUN "$INSTDIR\{name}.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Play {name} now"
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Function .onInit
  ${IfNot} ${RunningX64}
    MessageBox MB_ICONSTOP "{name} needs 64-bit Windows."
    Abort
  ${EndIf}
FunctionEnd

Section "{name}" SecGame
  SectionIn RO
  ; a reinstall starts clean, so files the new version dropped don't linger
  RMDir /r "$INSTDIR"
  SetOutPath "$INSTDIR"
  File /r "{game}/*.*"
  WriteUninstaller "$INSTDIR\Uninstall {name}.exe"
  CreateShortcut "$SMPROGRAMS\{name}.lnk" "$INSTDIR\{name}.exe"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\{key}" "DisplayName" "{name}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\{key}" "DisplayIcon" "$INSTDIR\{name}.exe"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\{key}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\{key}" "UninstallString" '"$INSTDIR\Uninstall {name}.exe"'
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\{key}" "QuietUninstallString" '"$INSTDIR\Uninstall {name}.exe" /S'
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\{key}" "NoModify" 1
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\{key}" "NoRepair" 1
  SectionGetSize ${SecGame} $0
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\{key}" "EstimatedSize" $0
SectionEnd

Section "Desktop shortcut" SecDesktop
  CreateShortcut "$DESKTOP\{name}.lnk" "$INSTDIR\{name}.exe"
SectionEnd

Section "Uninstall"
  ; (the folder only ever holds this game: the installer chose it, not the player)
  RMDir /r "$INSTDIR"
  Delete "$SMPROGRAMS\{name}.lnk"
  Delete "$DESKTOP\{name}.lnk"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\{key}"
SectionEnd
