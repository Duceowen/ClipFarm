; ClipFarm Windows installer (NSIS)
; Builds ClipFarm-Setup.exe. Installs per-user into %LOCALAPPDATA%\ClipFarm, so no admin/UAC prompt is needed.
;
; Expected layout in the staging folder (override with /DSTAGE=...):
;   <stage>/ClipFarm.exe
;   <stage>/ffmpeg/bin/ffmpeg.exe, ffprobe.exe, ffplay.exe
;   <stage>/FFMPEG-LICENSE.txt
;   <stage>/LICENSE
;
; Usage (from the repository root):
;   makensis -DSTAGE=..\clipfarm-release\stage -DOUTFILE=..\clipfarm-release\ClipFarm-Setup.exe installer/clipfarm.nsi

Unicode true
ManifestDPIAware true

!ifndef STAGE
  !define STAGE "..\..\clipfarm-release\stage"
!endif
!ifndef OUTFILE
  !define OUTFILE "..\..\clipfarm-release\ClipFarm-Setup.exe"
!endif
!ifndef APPVERSION
  !define APPVERSION "0.4.0"
!endif

!define APPNAME "ClipFarm"
!define UNINSTKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\ClipFarm"

Name "${APPNAME}"
OutFile "${OUTFILE}"
InstallDir "$LOCALAPPDATA\ClipFarm"
RequestExecutionLevel user
SetCompressor /SOLID lzma

!include "MUI2.nsh"

!define MUI_ICON "..\assets\clipfarm.ico"
!define MUI_UNICON "..\assets\clipfarm.ico"
!define MUI_ABORTWARNING
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\ClipFarm.exe"
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"

Section "ClipFarm (required)" SecMain
  SectionIn RO
  SetShellVarContext current

  SetOutPath "$INSTDIR"
  File "${STAGE}\ClipFarm.exe"
  File /nonfatal "${STAGE}\LICENSE"
  File /nonfatal "${STAGE}\FFMPEG-LICENSE.txt"

  SetOutPath "$INSTDIR\ffmpeg\bin"
  File "${STAGE}\ffmpeg\bin\ffmpeg.exe"
  File "${STAGE}\ffmpeg\bin\ffprobe.exe"
  File "${STAGE}\ffmpeg\bin\ffplay.exe"

  SetOutPath "$INSTDIR"
  CreateDirectory "$SMPROGRAMS\ClipFarm"
  CreateShortcut "$SMPROGRAMS\ClipFarm\ClipFarm.lnk" "$INSTDIR\ClipFarm.exe"
  CreateShortcut "$SMPROGRAMS\ClipFarm\Uninstall ClipFarm.lnk" "$INSTDIR\Uninstall.exe"

  WriteUninstaller "$INSTDIR\Uninstall.exe"

  ; Add/Remove Programs entry (per-user)
  WriteRegStr HKCU "${UNINSTKEY}" "DisplayName" "${APPNAME}"
  WriteRegStr HKCU "${UNINSTKEY}" "DisplayVersion" "${APPVERSION}"
  WriteRegStr HKCU "${UNINSTKEY}" "DisplayIcon" "$INSTDIR\ClipFarm.exe"
  WriteRegStr HKCU "${UNINSTKEY}" "Publisher" "ClipFarm Contributors"
  WriteRegStr HKCU "${UNINSTKEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTKEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegStr HKCU "${UNINSTKEY}" "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINSTKEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTKEY}" "NoRepair" 1
SectionEnd

Section /o "Desktop shortcut" SecDesktop
  SetShellVarContext current
  CreateShortcut "$DESKTOP\ClipFarm.lnk" "$INSTDIR\ClipFarm.exe"
SectionEnd

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SecMain} "ClipFarm and the bundled FFmpeg tools."
  !insertmacro MUI_DESCRIPTION_TEXT ${SecDesktop} "Add a ClipFarm shortcut to your desktop."
!insertmacro MUI_FUNCTION_DESCRIPTION_END

Section "Uninstall"
  SetShellVarContext current

  Delete "$INSTDIR\ClipFarm.exe"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\FFMPEG-LICENSE.txt"
  Delete "$INSTDIR\ffmpeg\bin\ffmpeg.exe"
  Delete "$INSTDIR\ffmpeg\bin\ffprobe.exe"
  Delete "$INSTDIR\ffmpeg\bin\ffplay.exe"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR\ffmpeg\bin"
  RMDir "$INSTDIR\ffmpeg"
  ; User settings and downloaded music are left alone unless the folder is empty.
  RMDir "$INSTDIR"

  Delete "$SMPROGRAMS\ClipFarm\ClipFarm.lnk"
  Delete "$SMPROGRAMS\ClipFarm\Uninstall ClipFarm.lnk"
  RMDir "$SMPROGRAMS\ClipFarm"
  Delete "$DESKTOP\ClipFarm.lnk"

  DeleteRegKey HKCU "${UNINSTKEY}"
SectionEnd
