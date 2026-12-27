; アプリは x64 だけなので、installer も 64 bit にする (32 bit の Windows には入れない)。
Target amd64-unicode
RequestExecutionLevel user
SetCompressor /SOLID lzma
ShowInstDetails show
ShowUninstDetails show

!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "Sections.nsh"
!include "x64.nsh"
!include "FileFunc.nsh"
!include "nsDialogs.nsh"

; One installer for both roles. $Role is "host" (kotoyose-host.exe and kotoyose-server.exe) or "child". A PC has one
; role. It is recorded in the uninstall key, which keeps the name it had when only the Child had an installer:
; Children installed by 2.7 and earlier update through it with /S /UPDATE, and have no recorded role.
!define PRODUCT "Kotoyose Child"
!define PRODUCT_ROOT "$LOCALAPPDATA\Programs\${PRODUCT}"
!define HOST_ROOT "$LOCALAPPDATA\Programs\Kotoyose"
!define ARP "Software\Microsoft\Windows\CurrentVersion\Uninstall\KotoyoseChild"
!define RUN "Software\Microsoft\Windows\CurrentVersion\Run"
; The Desktop app lives in the version folder. The Start menu, a taskbar pin and start at sign-in point at a small
; launcher at a fixed path, which opens the version recorded in InstalledBuildDirectory. Only when the launcher
; cannot be put in place does the Start menu point into the version folder.
!define DESKTOP_EXE "$INSTDIR\$VersionDir\bin\kotoyose-desktop.exe"
!define DESKTOP_LAUNCHER "$INSTDIR\KotoyoseDesktop.exe"
; The same value as the Desktop app's process (desktop-app/src/shell.rs).
!define DESKTOP_AUMID "Kotoyose.Desktop"
; Microsoft Edge WebView2 Runtime (Evergreen). The per-machine value is in the 32-bit view.
!define WEBVIEW2_CLIENT "Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"
!define APP "$INSTDIR\$VersionDir\bin\kotoyose-child-app.exe"
!define BACKGROUND "$INSTDIR\$VersionDir\bin\kotoyose-child-background.exe"
!define HOST_EXE "$INSTDIR\$VersionDir\bin\kotoyose-host.exe"

Name "Kotoyose ${PRODUCT_VERSION}"
OutFile "${OUTPUT}"
InstallDir "${PRODUCT_ROOT}"
InstallDirRegKey HKCU "${ARP}" "InstallRoot"
VIProductVersion "${FILE_VERSION}"
VIAddVersionKey /LANG=1033 "ProductName" "Kotoyose"
VIAddVersionKey /LANG=1033 "FileDescription" "Kotoyose Setup"
VIAddVersionKey /LANG=1033 "FileVersion" "${PRODUCT_VERSION}"
VIAddVersionKey /LANG=1033 "ProductVersion" "${PRODUCT_VERSION}"
VIAddVersionKey /LANG=1033 "LegalCopyright" "Kotoyose contributors"

Var CheckedDirectory
Var PreviousVersion
Var RuntimeFailed
Var InstallerMutex
Var OtherRoot
Var ShutdownRoot
Var VersionDir
Var AppUpdate
Var UpdateStaged
Var UpdateSelected
Var UpdateShortcut
Var PreviousBuildDirectory
Var PreviousDisplayVersion
Var PreviousRun
Var PreviousDesktop
Var DesktopWanted
Var UpdateDesktopShortcut
Var UpdateLauncher
Var HadLauncher
Var DesktopTarget
Var Role
Var PreviousRole
; The value under Run that starts this role at sign-in.
Var RunName
Var LogFolder
Var RoleHostRadio
Var RoleChildRadio
Var DesktopArguments

!macro SetupLogReset
    CreateDirectory "$LogFolder"
    ClearErrors
    FileOpen $R7 "$LogFolder\setup.log" w
    ${IfNot} ${Errors}
        FileWrite $R7 "setup ${PRODUCT_VERSION} (${BUILD_ID})$\r$\n"
        FileClose $R7
    ${EndIf}
    ClearErrors
!macroend

!macro SetupLog LINE
    ClearErrors
    FileOpen $R7 "$LogFolder\setup.log" a
    ${IfNot} ${Errors}
        FileSeek $R7 0 END
        FileWrite $R7 "${LINE}$\r$\n"
        FileClose $R7
    ${EndIf}
    ClearErrors
!macroend

!define MUI_ICON "${PAYLOAD}/kotoyose.ico"
!define MUI_UNICON "${PAYLOAD}/kotoyose.ico"
!define MUI_ABORTWARNING
!insertmacro MUI_PAGE_WELCOME
Page custom RolePage RolePageLeave
!define MUI_COMPONENTSPAGE_SMALLDESC
!insertmacro MUI_PAGE_COMPONENTS
!define MUI_PAGE_CUSTOMFUNCTION_LEAVE CheckDirectory
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN
!define MUI_FINISHPAGE_RUN_TEXT "Launch now"
!define MUI_FINISHPAGE_TEXT "Setup has installed Kotoyose Child. Launch now opens Settings, where you can add providers."
!define MUI_FINISHPAGE_RUN_FUNCTION LaunchApp
!define MUI_PAGE_CUSTOMFUNCTION_SHOW ShowFinish
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_COMPONENTS
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Section "Kotoyose" SEC_BASE
    SectionIn RO
SectionEnd

Section "Start at sign-in" SEC_AUTOSTART
SectionEnd

; Empty on purpose, like SEC_AUTOSTART: Section -Install reads the choice, because /UPDATE has no components page.
Section "Desktop app" SEC_DESKTOP
SectionEnd

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
    !insertmacro MUI_DESCRIPTION_TEXT ${SEC_BASE} "The programs that Kotoyose needs."
    !insertmacro MUI_DESCRIPTION_TEXT ${SEC_AUTOSTART} "Starts Kotoyose in the taskbar corner when you sign in to Windows."
    !insertmacro MUI_DESCRIPTION_TEXT ${SEC_DESKTOP} "Opens Kotoyose in its own window instead of the browser. Needs the Microsoft Edge WebView2 Runtime."
!insertmacro MUI_FUNCTION_DESCRIPTION_END

!macro AcquireSetupMutex
    ; The process owns this handle until the installer exits.
    System::Call 'kernel32::SetLastError(i 0)'
    System::Call 'kernel32::CreateMutexW(p 0, i 0, w "KotoyoseChildInstaller") p .r0 ?e'
    Pop $1
    ${If} $0 == 0
    ${OrIf} $1 == 183 ; ERROR_ALREADY_EXISTS
        ${If} $0 != 0
            System::Call 'kernel32::CloseHandle(p r0)'
        ${EndIf}
        MessageBox MB_ICONEXCLAMATION|MB_OK "Another setup or uninstall is already running." /SD IDOK
        SetErrorLevel 1
        Abort
    ${EndIf}
    StrCpy $InstallerMutex $0
!macroend

!macro CheckChildLock
    ; Match lock_state() in stop_child.c. Return the state in $0 and the Win32 error in $1.
    ; GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, OPEN_EXISTING
    System::Call 'kernel32::CreateFileW(w "$LOCALAPPDATA\kotoyose-child\instance.lock", i 0xC0000000, i 7, p 0, i 3, i 0, p 0) p .r2 ?e'
    Pop $1
    ${If} $2 == -1 ; INVALID_HANDLE_VALUE
        ${If} $1 == 2 ; ERROR_FILE_NOT_FOUND
        ${OrIf} $1 == 3 ; ERROR_PATH_NOT_FOUND
            StrCpy $0 "free"
        ${Else}
            StrCpy $0 "unknown"
        ${EndIf}
    ${Else}
        System::Call 'kernel32::LockFile(p r2, i 0, i 0, i 1, i 0) i .r0 ?e'
        Pop $1
        ${If} $0 != 0
            System::Call 'kernel32::UnlockFile(p r2, i 0, i 0, i 1, i 0)'
            StrCpy $0 "free"
        ${ElseIf} $1 == 33 ; ERROR_LOCK_VIOLATION
            StrCpy $0 "held"
        ${Else}
            StrCpy $0 "unknown"
        ${EndIf}
        System::Call 'kernel32::CloseHandle(p r2)'
    ${EndIf}
!macroend

!macro ExtractStopHelper
    InitPluginsDir
    ${IfNot} ${FileExists} "$PLUGINSDIR\stop-child.exe"
        ; If extraction is blocked, nsExec reports the start failure.
        SetOverwrite try
        File /oname=$PLUGINSDIR\stop-child.exe "${PAYLOAD}/stop-child.exe"
        SetOverwrite lastused
    ${EndIf}
!macroend

!macro StopChild PREFIX
Function ${PREFIX}StopChild
    !insertmacro CheckChildLock
    ${If} $0 == "free"
        Return
    ${EndIf}
    ${If} $0 == "unknown"
        MessageBox MB_ICONSTOP|MB_OK "Setup could not check whether Kotoyose Child is running (Win32 error $1). Check access to the child state folder, then try again." /SD IDOK
        SetErrorLevel 1
        Quit
    ${EndIf}
    MessageBox MB_ICONQUESTION|MB_YESNO|MB_DEFBUTTON2 "Kotoyose Child is running. Close it and continue?" /SD IDYES IDYES close_child
    SetErrorLevel 1
    Quit

close_child:
    !insertmacro ExtractStopHelper
    nsExec::Exec /TIMEOUT=60000 '"$PLUGINSDIR\stop-child.exe" close "$LOCALAPPDATA\kotoyose-child" "$ShutdownRoot\."'
    Pop $0
    ${If} $0 == 0
        Return
    ${ElseIf} $0 == "error"
        MessageBox MB_ICONSTOP|MB_OK "Setup could not start the close helper (nsExec $0). Exit Kotoyose Child from the system tray or allow stop-child.exe, then try again." /SD IDOK
    ${ElseIf} $0 == "timeout"
        MessageBox MB_ICONSTOP|MB_OK "The close helper timed out (nsExec $0). Exit Kotoyose Child from the system tray, then try again." /SD IDOK
    ${Else}
        MessageBox MB_ICONSTOP|MB_OK "Setup could not close Kotoyose Child (helper exit code $0). Exit it from the system tray, then try again." /SD IDOK
    ${EndIf}
    SetErrorLevel 1
    Quit
FunctionEnd
!macroend

; The desktop window is a separate process that holds its exe open. Closing it is independent of the
; child lock, so it has its own helper commands. It is skipped for /UPDATE: that installs a new version
; folder and leaves the running window alone.
; Return 1 in $0 when a desktop app might be installed under $ShutdownRoot: the recorded choice is on,
; or some version folder holds bin\kotoyose-desktop.exe. A Child-only setup then never runs the helper.
!macro DesktopInstalled PREFIX
Function ${PREFIX}DesktopInstalled
    Push $R0
    Push $R1
    StrCpy $0 0
    ClearErrors
    ReadRegDWORD $R0 HKCU "${ARP}" "DesktopApp"
    ${If} ${Errors}
        StrCpy $R0 0
        ClearErrors
    ${EndIf}
    ${If} $R0 == 1
        StrCpy $0 1
    ${Else}
        FindFirst $R0 $R1 "$ShutdownRoot\*"
        ${DoWhile} $R1 != ""
            ${If} $R1 != "."
            ${AndIf} $R1 != ".."
            ${AndIf} ${FileExists} "$ShutdownRoot\$R1\bin\kotoyose-desktop.exe"
                StrCpy $0 1
                ${ExitDo}
            ${EndIf}
            FindNext $R0 $R1
        ${Loop}
        ${If} $R0 != ""
            FindClose $R0
        ${EndIf}
    ${EndIf}
    Pop $R1
    Pop $R0
FunctionEnd
!macroend

; Ask before closing an open window, like StopChild does. A helper that cannot run or time out only warns:
; the setup goes on and fails later with its own message if a file is still locked.
; Only a window that stays open after the close request (helper exit code 1) stops the setup.
!macro StopDesktop PREFIX
Function ${PREFIX}StopDesktop
    Call ${PREFIX}DesktopInstalled
    ${If} $0 != 1
        !insertmacro SetupLog "desktop_stop: skipped (not installed)"
        Return
    ${EndIf}
    !insertmacro ExtractStopHelper
    nsExec::Exec /TIMEOUT=15000 '"$PLUGINSDIR\stop-child.exe" check-desktop "$ShutdownRoot\."'
    Pop $0
    ${If} $0 == 0
        !insertmacro SetupLog "desktop_stop: not running"
        Return
    ${ElseIf} $0 != 1
        ; "error", "timeout", or the helper could not look (2).
        !insertmacro SetupLog "desktop_stop: check failed ($0), continuing"
        DetailPrint "Could not check whether the Kotoyose desktop window is open ($0). Continuing."
        Return
    ${EndIf}
    MessageBox MB_ICONQUESTION|MB_YESNO|MB_DEFBUTTON2 "The Kotoyose desktop window is open. Close it and continue?" /SD IDYES IDYES close_desktop
    SetErrorLevel 1
    Quit

close_desktop:
    nsExec::Exec /TIMEOUT=30000 '"$PLUGINSDIR\stop-child.exe" close-desktop "$ShutdownRoot\."'
    Pop $0
    ${If} $0 == 0
        !insertmacro SetupLog "desktop_stop: closed"
        Return
    ${ElseIf} $0 == 1
        MessageBox MB_ICONSTOP|MB_OK "Setup could not close the Kotoyose desktop window. Close it, then try again." /SD IDOK
        SetErrorLevel 1
        Quit
    ${EndIf}
    !insertmacro SetupLog "desktop_stop: close failed ($0), continuing"
    DetailPrint "Could not close the Kotoyose desktop window ($0). Continuing."
FunctionEnd
!macroend

; The supervisor of the Host answers for itself: every version uses the same lock, so the installed one can close a
; Host that runs from another version folder. It also stops the server, the CLIs and the commands it started.
!macro StopHost PREFIX
Function ${PREFIX}StopHost
    ReadRegStr $R9 HKCU "${ARP}" "InstalledBuildDirectory"
    StrCpy $R9 "$ShutdownRoot\$R9\bin\kotoyose-host.exe"
    ${IfNot} ${FileExists} "$R9"
        Return
    ${EndIf}
    nsExec::Exec /TIMEOUT=15000 '"$R9" status'
    Pop $0
    ${If} $0 == 0
        Return
    ${ElseIf} $0 == 1
        MessageBox MB_ICONQUESTION|MB_YESNO|MB_DEFBUTTON2 "Kotoyose is running. Close it and continue? Running chats and commands stop." /SD IDYES IDYES close_host
        SetErrorLevel 1
        Quit
    ${EndIf}
    !insertmacro SetupLog "host_stop: check failed ($0)"
    MessageBox MB_ICONSTOP|MB_OK "Setup could not check whether Kotoyose is running ($0). Exit it from its icon in the taskbar corner, then try again." /SD IDOK
    SetErrorLevel 1
    Quit

close_host:
    nsExec::Exec /TIMEOUT=60000 '"$R9" quit'
    Pop $0
    !insertmacro SetupLog "host_stop: $0"
    ${If} $0 != 0
        MessageBox MB_ICONSTOP|MB_OK "Setup could not close Kotoyose ($0). Exit it from its icon in the taskbar corner, then try again." /SD IDOK
        SetErrorLevel 1
        Quit
    ${EndIf}
FunctionEnd
!macroend

!insertmacro StopChild ""
!insertmacro StopChild "un."
!insertmacro DesktopInstalled ""
!insertmacro DesktopInstalled "un."
!insertmacro StopDesktop ""
!insertmacro StopDesktop "un."
!insertmacro StopHost ""
!insertmacro StopHost "un."

; Everything that follows from $Role.
!macro ApplyRole
    ${If} $Role == "host"
        StrCpy $RunName "KotoyoseHost"
        StrCpy $LogFolder "$LOCALAPPDATA\kotoyose\logs"
    ${Else}
        StrCpy $RunName "KotoyoseChild"
        StrCpy $LogFolder "$LOCALAPPDATA\kotoyose-child\logs"
    ${EndIf}
!macroend

; Return the recorded role in $0: "host", "child", or "" when nothing is installed.
Function ReadRole
    ReadRegStr $0 HKCU "${ARP}" "Role"
    ${If} $0 != "host"
        StrCpy $0 ""
        ReadRegStr $1 HKCU "${ARP}" "InstallRoot"
        ${If} $1 != ""
            StrCpy $0 "child"
        ${EndIf}
    ${EndIf}
FunctionEnd

; The role before anyone chose on the page: the recorded one, then /ROLE=host|child, and for a new PC the Host.
; A silent setup without /ROLE stays a Child, as it always was. /UPDATE never changes the role.
Function SelectRoleDefault
    Call ReadRole
    StrCpy $PreviousRole $0
    StrCpy $Role $0
    ${If} $AppUpdate == "1"
        ${If} $Role == ""
            StrCpy $Role "child"
        ${EndIf}
        Return
    ${EndIf}
    ${GetParameters} $0
    ${GetOptions} $0 "/ROLE=" $1
    ${IfNot} ${Errors}
        ${If} $1 != "host"
        ${AndIf} $1 != "child"
            MessageBox MB_ICONSTOP|MB_OK "/ROLE must be host or child." /SD IDOK
            SetErrorLevel 1
            Abort
        ${EndIf}
        StrCpy $Role $1
        Return
    ${EndIf}
    ClearErrors
    ${If} $Role == ""
        ${If} ${Silent}
            StrCpy $Role "child"
        ${Else}
            StrCpy $Role "host"
        ${EndIf}
    ${EndIf}
FunctionEnd

; A new installation goes to the folder of its role, unless the owner chose one.
Function SelectRoleFolder
    ${If} $PreviousRole == ""
        ${If} $Role == "host"
        ${AndIf} $INSTDIR == "${PRODUCT_ROOT}"
            StrCpy $INSTDIR "${HOST_ROOT}"
        ${ElseIf} $Role == "child"
        ${AndIf} $INSTDIR == "${HOST_ROOT}"
            StrCpy $INSTDIR "${PRODUCT_ROOT}"
        ${EndIf}
    ${EndIf}
FunctionEnd

Function RolePage
    !insertmacro MUI_HEADER_TEXT "How will you use this PC?" "One machine runs Kotoyose. Others can connect to it."
    nsDialogs::Create 1018
    Pop $0
    ${If} $0 == error
        Abort
    ${EndIf}
    ${NSD_CreateRadioButton} 0 10u 100% 12u "&Run Kotoyose on this PC (Host)"
    Pop $RoleHostRadio
    ${NSD_CreateLabel} 12u 24u -12u 20u "Choose this for your first PC, or your only one."
    Pop $0
    ${NSD_CreateRadioButton} 0 54u 100% 12u "&Connect this PC to another machine that runs Kotoyose (Child)"
    Pop $RoleChildRadio
    ${NSD_CreateLabel} 12u 68u -12u 20u "The other machine can then work on this PC. You need an enrollment code from it."
    Pop $0
    ${If} $Role == "host"
        ${NSD_Check} $RoleHostRadio
        ${NSD_SetFocus} $RoleHostRadio
    ${Else}
        ${NSD_Check} $RoleChildRadio
        ${NSD_SetFocus} $RoleChildRadio
    ${EndIf}
    nsDialogs::Show
FunctionEnd

Function RolePageLeave
    ${NSD_GetState} $RoleHostRadio $0
    StrCpy $1 "child"
    ${If} $0 == ${BST_CHECKED}
        StrCpy $1 "host"
    ${EndIf}
    ${If} $PreviousRole != ""
    ${AndIf} $PreviousRole != $1
        ${If} $1 == "host"
            StrCpy $2 "This PC is set up as a Child now. Setup replaces it with the Host. The Child's settings are kept."
        ${Else}
            StrCpy $2 "This PC is set up as the Host now. Setup replaces it with a Child. Your chats and settings are kept, but you cannot open them until you install the Host again."
        ${EndIf}
        MessageBox MB_ICONEXCLAMATION|MB_OKCANCEL "$2" IDOK +2
        Abort
    ${EndIf}
    StrCpy $Role $1
    !insertmacro ApplyRole
    Call SelectRoleFolder
FunctionEnd

; Return 1 in $0 when the Microsoft Edge WebView2 Runtime is installed (per machine or per user).
Function DetectWebView2
    StrCpy $0 0
    ReadRegStr $1 HKLM "SOFTWARE\WOW6432Node\${WEBVIEW2_CLIENT}" "pv"
    ${If} $1 == ""
        ReadRegStr $1 HKCU "Software\${WEBVIEW2_CLIENT}" "pv"
    ${EndIf}
    ${If} $1 != ""
    ${AndIf} $1 != "0.0.0.0"
        StrCpy $0 1
    ${EndIf}
FunctionEnd

; Decide the default for the Desktop app component, in this order:
;   1. /DESKTOP=1|0
;   2. an earlier choice of 1 stays on, even for /S (a reinstall must not drop an installed window)
;   3. /S leaves it off
;   4. otherwise WebView2 detection. An earlier 0 is not carried over, so detection decides again.
Function SelectDesktopDefault
    ${GetParameters} $0
    ${GetOptions} $0 "/DESKTOP=" $1
    ${IfNot} ${Errors}
        ${If} $1 == "1"
            !insertmacro SelectSection ${SEC_DESKTOP}
        ${Else}
            !insertmacro UnselectSection ${SEC_DESKTOP}
        ${EndIf}
        Return
    ${EndIf}
    ClearErrors
    ReadRegDWORD $1 HKCU "${ARP}" "DesktopApp"
    ${IfNot} ${Errors}
    ${AndIf} $1 == 1
        !insertmacro SelectSection ${SEC_DESKTOP}
        Return
    ${EndIf}
    ClearErrors
    ${If} ${Silent}
        !insertmacro UnselectSection ${SEC_DESKTOP}
        Return
    ${EndIf}
    Call DetectWebView2
    ${If} $0 == 1
        !insertmacro SelectSection ${SEC_DESKTOP}
    ${Else}
        !insertmacro UnselectSection ${SEC_DESKTOP}
    ${EndIf}
FunctionEnd

Function .onInit
    SetShellVarContext current
    ${IfNot} ${RunningX64}
        MessageBox MB_ICONSTOP|MB_OK "Kotoyose requires Windows 11 x64." /SD IDOK
        SetErrorLevel 1
        Abort
    ${EndIf}
    SetRegView 64
    !insertmacro AcquireSetupMutex
    ReadRegStr $ShutdownRoot HKCU "${ARP}" "InstallRoot"
    ${If} $ShutdownRoot == ""
        ReadRegStr $ShutdownRoot HKCU "${ARP}" "InstallLocation"
    ${EndIf}
    ${If} $ShutdownRoot == ""
        StrCpy $ShutdownRoot "${PRODUCT_ROOT}"
    ${EndIf}
    StrCpy $VersionDir "${PRODUCT_VERSION}"
    ${GetParameters} $0
    ${GetOptions} $0 "/UPDATE" $1
    ${IfNot} ${Errors}
        StrCpy $AppUpdate "1"
        StrCpy $VersionDir "${PRODUCT_VERSION}-${BUILD_ID}"
        StrCpy $INSTDIR $ShutdownRoot
    ${EndIf}
    Call SelectRoleDefault
    !insertmacro ApplyRole
    ${If} $AppUpdate != "1"
        Call SelectDesktopDefault
        Call SelectRoleFolder
    ${EndIf}
    !insertmacro SetupLogReset
    !insertmacro SetupLog "init: app_update=$AppUpdate version_dir=$VersionDir role=$Role previous=$PreviousRole"
    Call StopRunning
FunctionEnd

; An update of the Host runs from the Host itself. The new version goes to its own folder, and the Host moves over to
; it after this setup has finished.
Function StopRunning
    ${If} $AppUpdate == "1"
    ${AndIf} $Role == "host"
        Return
    ${EndIf}
    Call StopChild
    Call StopHost
FunctionEnd

Function LaunchApp
    ${If} $Role == "host"
        Call LaunchHost
    ${Else}
        Call LaunchChild
    ${EndIf}
FunctionEnd

Function LaunchHost
    ${If} $AppUpdate == "1"
        ; The running Host starts the new version.
        StrCpy $UpdateStaged "0"
        SetErrorLevel 0
        Return
    ${EndIf}
    SetOutPath "$INSTDIR"
    StrCpy $0 "--open"
    ${If} ${Silent}
        StrCpy $0 ""
    ${EndIf}
    ClearErrors
    Exec '"${HOST_EXE}" $0'
    ${If} ${Errors}
        !insertmacro SetupLog "launch: failed"
        SetErrorLevel 2
    ${EndIf}
FunctionEnd

Function LaunchChild
    SetOutPath "$INSTDIR\$VersionDir\bin"
    ClearErrors
    Exec '"${BACKGROUND}" --open-settings'
    ${If} ${Errors}
        !insertmacro SetupLog "launch: failed"
        ${If} $AppUpdate == "1"
            Call AbortInstall
        ${EndIf}
        SetErrorLevel 2
    ${ElseIf} $AppUpdate == "1"
        !insertmacro SetupLog "launch: ok"
        StrCpy $UpdateStaged "0"
        SetErrorLevel 0
    ${EndIf}
FunctionEnd

Function .onInstSuccess
    IfSilent 0 done
    ${If} $RuntimeFailed != "1"
        Call LaunchApp
    ${EndIf}
done:
FunctionEnd

Function ReleaseInstallerMutex
    ${If} $InstallerMutex != 0
        System::Call 'kernel32::CloseHandle(p $InstallerMutex)'
        StrCpy $InstallerMutex 0
    ${EndIf}
FunctionEnd

Function AcquireInstallerMutex
    System::Call 'kernel32::SetLastError(i 0)'
    System::Call 'kernel32::CreateMutexW(p 0, i 0, w "KotoyoseChildInstaller") p .r0 ?e'
    Pop $1
    ${If} $0 == 0
    ${OrIf} $1 == 183 ; ERROR_ALREADY_EXISTS
        ${If} $0 != 0
            System::Call 'kernel32::CloseHandle(p r0)'
        ${EndIf}
        StrCpy $InstallerMutex 0
    ${Else}
        StrCpy $InstallerMutex $0
    ${EndIf}
FunctionEnd

Function ProviderRepairPending
    StrCpy $0 0
    !include "${PAYLOAD}\provider-repairs.nsh"
FunctionEnd

; Run a child app command passed in $R0. Return the exit code or error token in $0.
; Prefer nsExec::ExecToLog to keep the console hidden and copy output into Setup.
; If nsExec cannot load or cannot start the process (for example when %TEMP%
; plugin execution is blocked by endpoint policy), fall back to built-in ExecWait.
Function RunChildApp
    Push "__nsexec_missing__"
    ClearErrors
    nsExec::ExecToLog '$R0'
    ${If} ${Errors}
        StrCpy $0 "__nsexec_missing__"
        StrCpy $R8 0
        ${DoWhile} $R8 < 4
            Pop $R9
            ${If} $R9 == "__nsexec_missing__"
                ${ExitDo}
            ${EndIf}
            IntOp $R8 $R8 + 1
        ${Loop}
    ${Else}
        Pop $0
        ${If} $0 != "__nsexec_missing__"
            StrCpy $R8 0
            ${DoWhile} $R8 < 4
                Pop $R9
                ${If} $R9 == "__nsexec_missing__"
                    ${ExitDo}
                ${EndIf}
                IntOp $R8 $R8 + 1
            ${Loop}
        ${EndIf}
    ${EndIf}
    ${If} $0 == "__nsexec_missing__"
    ${OrIf} $0 == "error"
    ${OrIf} $0 == $R0
    ${OrIf} $0 < 0
        !insertmacro SetupLog "run_child_app: nsexec=$0 fallback=ExecWait"
        DetailPrint "nsExec could not start the command ($0); falling back to ExecWait."
        ClearErrors
        ExecWait '$R0' $0
        ${If} ${Errors}
            StrCpy $0 "exec-error"
        ${EndIf}
        !insertmacro SetupLog "run_child_app: execwait=$0"
    ${Else}
        !insertmacro SetupLog "run_child_app: nsexec=$0"
    ${EndIf}
FunctionEnd

; Set the AppUserModelID on the shortcut in $R0. A failure only means no toasts until the Desktop app sets it
; itself at start-up, so it is logged and Setup goes on.
Function TagDesktopShortcut
    !insertmacro ExtractStopHelper
    nsExec::Exec /TIMEOUT=15000 '"$PLUGINSDIR\stop-child.exe" set-aumid "$R0" "${DESKTOP_AUMID}"'
    Pop $0
    !insertmacro SetupLog "desktop_shortcut: aumid=$0"
    ClearErrors
FunctionEnd

; Return 1 in $0 when the launcher is there as a file (not a folder of that name).
Function LauncherExists
    StrCpy $0 0
    ${If} ${FileExists} "${DESKTOP_LAUNCHER}"
    ${AndIfNot} ${FileExists} "${DESKTOP_LAUNCHER}\*.*"
        StrCpy $0 1
    ${EndIf}
FunctionEnd

; Put the launcher in place and set $DesktopTarget to what the Start menu shortcut points at: the launcher, or the
; version folder's exe when there is no launcher (the optional component never stops a setup or a Child update).
; An existing launcher that cannot be replaced (it is running) is kept: it does not depend on the version.
Function InstallLauncher
    InitPluginsDir
    ClearErrors
    Delete "$PLUGINSDIR\KotoyoseDesktop.exe"
    ; Recorded apart from the backup: a rollback removes the launcher only when there was none before.
    Call LauncherExists
    StrCpy $HadLauncher $0
    ${If} $HadLauncher == 1
        ; CopyFileW rather than CopyFiles, which can show its own dialog.
        System::Call 'kernel32::CopyFileW(w "${DESKTOP_LAUNCHER}", w "$PLUGINSDIR\KotoyoseDesktop.exe", i 0) i .r0'
        ${If} $0 == 0
            !insertmacro SetupLog "desktop_launcher: backup_failed"
        ${EndIf}
    ${EndIf}
    SetOutPath "$INSTDIR"
    ; "try": a file that cannot be written only sets the error flag.
    SetOverwrite try
    File /oname=KotoyoseDesktop.new.exe "${PAYLOAD}/bin/kotoyose-desktop-launcher.exe"
    SetOverwrite lastused
    System::Call 'kernel32::MoveFileExW(w "$INSTDIR\KotoyoseDesktop.new.exe", w "${DESKTOP_LAUNCHER}", i 1) i .r0'
    ${If} $0 == 0
        !insertmacro SetupLog "desktop_launcher: replace_failed"
        Delete "$INSTDIR\KotoyoseDesktop.new.exe"
    ${Else}
        ${If} $AppUpdate == "1"
            StrCpy $UpdateLauncher "1"
        ${EndIf}
    ${EndIf}
    Call LauncherExists
    ${If} $0 == 1
        StrCpy $DesktopTarget "${DESKTOP_LAUNCHER}"
    ${Else}
        StrCpy $DesktopTarget "${DESKTOP_EXE}"
        !insertmacro SetupLog "desktop_launcher: missing, the shortcut points at the version folder"
        DetailPrint "Could not install the Desktop app launcher. The Start menu opens this version directly."
        ; Not during an update: nothing may wait for an answer there.
        ${If} $AppUpdate != "1"
            MessageBox MB_ICONEXCLAMATION|MB_OK "Could not install the Desktop app launcher, so the Start menu opens this version directly. A taskbar pin would stop working after an update. Run Setup again to repair it." /SD IDOK
        ${EndIf}
    ${EndIf}
    ClearErrors
FunctionEnd

Function RollbackUpdate
    ${If} $UpdateStaged != "1"
        Return
    ${EndIf}
    SetOutPath "$INSTDIR"
    Delete "$SMPROGRAMS\${PRODUCT}.pending.lnk"
    Delete "$SMPROGRAMS\Kotoyose.pending.lnk"
    Delete "$INSTDIR\KotoyoseDesktop.new.exe"
    ; Put the earlier launcher back. Without a backup the new one stays: any version's launcher works.
    ${If} $UpdateLauncher == "1"
        ${If} $HadLauncher != 1
            Delete "${DESKTOP_LAUNCHER}"
        ${ElseIf} ${FileExists} "$PLUGINSDIR\KotoyoseDesktop.exe"
            System::Call 'kernel32::CopyFileW(w "$PLUGINSDIR\KotoyoseDesktop.exe", w "${DESKTOP_LAUNCHER}", i 0)'
        ${EndIf}
    ${EndIf}
    ${If} $UpdateSelected == "1"
        ClearErrors
        ${If} $PreviousBuildDirectory == ""
            DeleteRegValue HKCU "${ARP}" "InstalledBuildDirectory"
        ${Else}
            WriteRegStr HKCU "${ARP}" "InstalledBuildDirectory" "$PreviousBuildDirectory"
        ${EndIf}
        WriteRegStr HKCU "${ARP}" "DisplayVersion" "$PreviousDisplayVersion"
        ${If} ${Errors}
            Return
        ${EndIf}
        ${If} $PreviousRun == ""
            DeleteRegValue HKCU "${RUN}" "$RunName"
        ${Else}
            WriteRegStr HKCU "${RUN}" "$RunName" "$PreviousRun"
        ${EndIf}
        ${If} $PreviousDesktop == ""
            DeleteRegValue HKCU "${ARP}" "DesktopApp"
        ${Else}
            WriteRegDWORD HKCU "${ARP}" "DesktopApp" $PreviousDesktop
        ${EndIf}
    ${EndIf}
    ${If} $UpdateDesktopShortcut == "1"
        ${If} ${FileExists} "$PLUGINSDIR\Kotoyose.lnk"
            CopyFiles /SILENT "$PLUGINSDIR\Kotoyose.lnk" "$SMPROGRAMS"
        ${Else}
            Delete "$SMPROGRAMS\Kotoyose.lnk"
        ${EndIf}
    ${EndIf}
    ${If} $UpdateShortcut == "1"
        ${If} ${FileExists} "$PLUGINSDIR\${PRODUCT}.lnk"
            CopyFiles /SILENT "$PLUGINSDIR\${PRODUCT}.lnk" "$SMPROGRAMS"
        ${Else}
            Delete "$SMPROGRAMS\${PRODUCT}.lnk"
        ${EndIf}
    ${EndIf}
    ClearErrors
    RMDir /r "$INSTDIR\$VersionDir"
    ${If} ${Errors}
        Sleep 100
        ClearErrors
        RMDir /r "$INSTDIR\$VersionDir"
        ${If} ${Errors}
            FileOpen $0 "$INSTDIR\$VersionDir\kotoyose-child.pending" w
            FileClose $0
        ${EndIf}
    ${EndIf}
    StrCpy $UpdateStaged "0"
FunctionEnd

Function AbortInstall
    !insertmacro SetupLog "abort_install: staged=$UpdateStaged selected=$UpdateSelected shortcut=$UpdateShortcut"
    Call RollbackUpdate
    SetErrorLevel 2
    Quit
FunctionEnd

Function .onInstFailed
    Call RollbackUpdate
    SetErrorLevel 2
FunctionEnd

Function CheckDirectory
directory_start:
    ; GetFullPathName returns an empty string for a path that does not exist yet,
    ; which is the normal case for a fresh install. Keep the chosen path then.
    StrCpy $0 $INSTDIR
    GetFullPathName $INSTDIR "$INSTDIR"
    ${If} $INSTDIR == ""
        StrCpy $INSTDIR $0
    ${EndIf}
    ${GetRoot} "$INSTDIR" $0
    ${If} $0 == ""
    ${OrIf} $INSTDIR == "$0"
    ${OrIf} $INSTDIR == "$0\"
        MessageBox MB_ICONSTOP|MB_OK "Choose a folder inside the drive. Setup cannot install in the drive root." /SD IDOK
        SetErrorLevel 1
        Abort
    ${EndIf}

    ReadRegStr $1 HKCU "${ARP}" "InstallRoot"
    ReadRegStr $PreviousVersion HKCU "${ARP}" "InstalledBuildDirectory"
    ${If} $PreviousVersion == ""
        ReadRegStr $PreviousVersion HKCU "${ARP}" "DisplayVersion"
    ${EndIf}
    ${If} $1 != ""
        StrCpy $2 $1
        GetFullPathName $1 "$1"
        ${If} $1 == ""
            StrCpy $1 $2
        ${EndIf}
        ${If} $INSTDIR != $1
            ${If} ${FileExists} "$1\Uninstall.exe"
            ${OrIf} ${FileExists} "$1\$PreviousVersion\bin\kotoyose-child-app.exe"
            ${OrIf} ${FileExists} "$1\$PreviousVersion\bin\kotoyose-host.exe"
                StrCpy $OtherRoot $1
                MessageBox MB_ICONQUESTION|MB_YESNOCANCEL "Kotoyose is already installed in $OtherRoot.$\r$\n$\r$\nYes uses that folder.$\r$\nNo uninstalls it, then installs in the folder you chose.$\r$\nCancel closes Setup." /SD IDCANCEL IDYES reuse IDNO remove_other
                SetErrorLevel 1
                Abort
            ${EndIf}
            StrCpy $PreviousVersion ""
        ${EndIf}
    ${EndIf}
    Goto path_length

remove_other:
    ${IfNot} ${FileExists} "$OtherRoot\Uninstall.exe"
        MessageBox MB_ICONSTOP|MB_OK "The existing installation has no uninstaller. Remove it from $OtherRoot, then run Setup again." /SD IDOK
        SetErrorLevel 1
        Abort
    ${EndIf}
    Call StopRunning
    Call StopDesktop
    ; The uninstaller takes the same mutex. Release it, wait, then take it back.
    Call ReleaseInstallerMutex
    ExecWait '"$OtherRoot\Uninstall.exe" /S _?=$OtherRoot' $2
    Call AcquireInstallerMutex
    ${If} $InstallerMutex == 0
        MessageBox MB_ICONSTOP|MB_OK "Another setup started while the existing installation was being removed." /SD IDOK
        SetErrorLevel 1
        Abort
    ${EndIf}
    ${If} $2 != 0
        MessageBox MB_ICONSTOP|MB_OK "Could not uninstall the existing installation. Remove it from Windows Settings, then run Setup again." /SD IDOK
        SetErrorLevel 1
        Abort
    ${EndIf}
    StrCpy $PreviousVersion ""

path_length:
    ${If} $CheckedDirectory != $INSTDIR
        StrLen $0 "$INSTDIR\$VersionDir"
        ${If} $0 >= 120
            DetailPrint "The installation path may exceed Windows path limits for application files."
            MessageBox MB_ICONEXCLAMATION|MB_YESNO "Program files may exceed Windows path limits in this folder. Long paths stay under Windows' own setting. Choose No to pick a shorter path, or Yes to continue." /SD IDYES IDYES checked
            SetErrorLevel 1
            Abort
        ${EndIf}
    ${EndIf}
checked:
    StrCpy $CheckedDirectory $INSTDIR
    SetErrorLevel 0
    Return
reuse:
    StrCpy $INSTDIR $OtherRoot
    Goto directory_start
FunctionEnd

Function ShowFinish
    ${If} $Role == "host"
        ${NSD_SetText} $mui.FinishPage.Text "Kotoyose is installed. Launch now opens it. Later, open it from the Start menu, or from its icon in the taskbar corner."
        Return
    ${EndIf}
    Call ProviderRepairPending
    ${If} $0 == 1
        ${If} $RuntimeFailed == "1"
            ${NSD_SetText} $mui.FinishPage.Text "The runtime check failed. Run Setup again. Providers marked Needs reinstall can also be repaired in Providers once the runtime is ready."
        ${Else}
            ${NSD_SetText} $mui.FinishPage.Text "When Kotoyose Child starts, it tries to reinstall previously installed providers allowed by your child policy. You can repair the others in Providers."
        ${EndIf}
    ${EndIf}
FunctionEnd

Function RepairChild
    DetailPrint "Checking the Pure Rust runtime."
    ${If} $PreviousVersion == ""
        StrCpy $R0 '"${APP}" repair'
    ${Else}
        StrCpy $R0 '"${APP}" repair --previous "$PreviousVersion"'
    ${EndIf}
    Call RunChildApp
    !insertmacro SetupLog "repair: status=$0"
    ${If} $0 != 0
        StrCpy $RuntimeFailed "1"
        DetailPrint "The runtime check failed ($0)."
        ${If} $AppUpdate == "1"
            Call AbortInstall
        ${EndIf}
        MessageBox MB_ICONEXCLAMATION|MB_OK "The app was installed, but its runtime check failed (status: $0). See repair.log in the child log folder (default: $LOCALAPPDATA\kotoyose-child\logs\repair.log). Run Setup again or run kotoyose-child-app.exe repair from the installed bin folder." /SD IDOK
        SetErrorLevel 2
    ${EndIf}
    Call ProviderRepairPending
    ${If} $0 == 1
        DetailPrint "When Kotoyose Child starts, it tries to reinstall previously installed providers allowed by your child policy. You can repair the others in Providers."
    ${EndIf}
FunctionEnd

; Register or remove start at sign-in as chosen in $1 ("on" or "off").
Function RegisterHost
    ClearErrors
    ${If} $1 == "on"
        WriteRegStr HKCU "${RUN}" "KotoyoseHost" '"${HOST_EXE}"'
    ${Else}
        ReadRegStr $2 HKCU "${RUN}" "KotoyoseHost"
        ${If} ${Errors}
            ClearErrors
        ${Else}
            DeleteRegValue HKCU "${RUN}" "KotoyoseHost"
        ${EndIf}
    ${EndIf}
    StrCpy $0 0
    ${If} ${Errors}
        StrCpy $0 "registry"
        ClearErrors
    ${EndIf}
FunctionEnd

; The same for the Child, which also removes the scheduled task of older versions.
Function RegisterChild
    StrCpy $R0 '"${APP}" autostart $1'
    Call RunChildApp
    ${If} $0 == "exec-error"
    ${OrIf} $0 < 0
        ${If} $1 == "on"
            ${If} ${FileExists} "${BACKGROUND}"
                ClearErrors
                WriteRegStr HKCU "${RUN}" "KotoyoseChild" '"${BACKGROUND}"'
                ${IfNot} ${Errors}
                    DetailPrint "Registered start at sign-in directly."
                    StrCpy $0 0
                ${EndIf}
            ${EndIf}
        ${Else}
            ClearErrors
            ReadRegStr $2 HKCU "${RUN}" "KotoyoseChild"
            ${If} ${Errors}
                StrCpy $0 0
            ${Else}
                ClearErrors
                DeleteRegValue HKCU "${RUN}" "KotoyoseChild"
                ${IfNot} ${Errors}
                    DetailPrint "Removed start at sign-in directly."
                    StrCpy $0 0
                ${EndIf}
            ${EndIf}
        ${EndIf}
    ${EndIf}
FunctionEnd

; Take out what the other role had registered and installed. Its data stays.
Function RemoveOtherRole
    ${If} $PreviousRole == ""
    ${OrIf} $PreviousRole == $Role
        Return
    ${EndIf}
    !insertmacro SetupLog "role: $PreviousRole to $Role"
    ${If} $Role == "host"
        DeleteRegValue HKCU "${RUN}" "KotoyoseChild"
        Delete "$SMPROGRAMS\${PRODUCT}.lnk"
        StrCpy $R1 "$INSTDIR\$VersionDir\bin"
        Delete "$R1\kotoyose-child-app.exe"
        Delete "$R1\kotoyose-child-background.exe"
        Delete "$R1\child-build-id"
    ${Else}
        DeleteRegValue HKCU "${RUN}" "KotoyoseHost"
        DeleteRegValue HKCU "${ARP}" "HostUrl"
        Delete "$SMPROGRAMS\Kotoyose.lnk"
        StrCpy $R1 "$INSTDIR\$VersionDir\bin"
        Delete "$R1\kotoyose-host.exe"
        Delete "$R1\kotoyose-server.exe"
    ${EndIf}
    ClearErrors
FunctionEnd

Section -Install
    !insertmacro SetupLog "section_install: start"
    Call CheckDirectory
    Call StopRunning
    ; Read before anything is written, so the rollback and the removal below see the earlier choice.
    ClearErrors
    ReadRegDWORD $PreviousDesktop HKCU "${ARP}" "DesktopApp"
    ${If} ${Errors}
        StrCpy $PreviousDesktop ""
        ClearErrors
    ${EndIf}
    ; /UPDATE keeps the earlier choice (no components page). Otherwise the page decides.
    StrCpy $DesktopWanted "0"
    ${If} $AppUpdate == "1"
        ${If} $PreviousDesktop == 1
            StrCpy $DesktopWanted "1"
        ${EndIf}
    ${ElseIf} ${SectionIsSelected} ${SEC_DESKTOP}
        StrCpy $DesktopWanted "1"
    ${EndIf}
    ${If} $AppUpdate != "1"
        ; The same version folder is reused, so a running window would lock its exe.
        Call StopDesktop
    ${EndIf}
    ${If} $AppUpdate == "1"
        ReadRegStr $PreviousBuildDirectory HKCU "${ARP}" "InstalledBuildDirectory"
        ReadRegStr $PreviousDisplayVersion HKCU "${ARP}" "DisplayVersion"
        ReadRegStr $PreviousRun HKCU "${RUN}" "$RunName"
        !insertmacro SetupLog "update_meta: prev=$PreviousVersion prev_dir=$PreviousBuildDirectory"
        ${If} $VersionDir == $PreviousVersion
            !insertmacro SetupLog "update_abort: same_version_dir"
            SetErrorLevel 2
            Quit
        ${EndIf}
        System::Call 'kernel32::GetFileAttributesW(w "$INSTDIR\$VersionDir") i .r0'
        ${If} $0 != -1
            IntOp $0 $0 & 0x400 ; FILE_ATTRIBUTE_REPARSE_POINT
            ${If} $0 != 0
                !insertmacro SetupLog "update_abort: reparse_point"
                SetErrorLevel 2
                Quit
            ${EndIf}
        ${EndIf}
    ${EndIf}
    ${If} ${FileExists} "$INSTDIR\$VersionDir\*"
    ${AndIfNot} ${FileExists} "$INSTDIR\$VersionDir\kotoyose-child.install"
    ${AndIfNot} ${FileExists} "$INSTDIR\$VersionDir\kotoyose-child.pending"
        ; Earlier installers had no marker, and only used the default location.
        ${If} $INSTDIR != "${PRODUCT_ROOT}"
        ${OrIfNot} ${FileExists} "${APP}"
            MessageBox MB_ICONSTOP|MB_OK "This location already contains a folder named ${PRODUCT_VERSION}. Choose a different installation directory." /SD IDOK
            SetErrorLevel 1
            Abort
        ${EndIf}
    ${EndIf}
    ClearErrors
    ${If} $AppUpdate == "1"
        StrCpy $UpdateStaged "1"
    ${EndIf}
    SetOutPath "$INSTDIR\$VersionDir"
    ${If} $AppUpdate == "1"
        FileOpen $0 "$INSTDIR\$VersionDir\kotoyose-child.pending" w
        FileClose $0
        ${If} ${Errors}
            Call AbortInstall
        ${EndIf}
    ${EndIf}
    SetOutPath "$INSTDIR\$VersionDir\bin"
    ${If} $Role == "host"
        File "${PAYLOAD}/bin/kotoyose-host.exe"
        File "${PAYLOAD}/bin/kotoyose-server.exe"
    ${Else}
        File "${PAYLOAD}/bin/kotoyose-child-app.exe"
        File "${PAYLOAD}/bin/kotoyose-child-background.exe"
    ${EndIf}
    ${If} $DesktopWanted == "1"
        File "${PAYLOAD}/bin/kotoyose-desktop.exe"
        File "${PAYLOAD}/bin/WebView2Loader.dll"
    ${EndIf}
    SetOutPath "$INSTDIR\$VersionDir\licenses"
    File /r "${PAYLOAD}/licenses/*"

    ${If} ${Errors}
        !insertmacro SetupLog "extract: failed"
        Call AbortInstall
    ${EndIf}
    !insertmacro SetupLog "extract: ok prev=$PreviousVersion"
    SetOutPath "$INSTDIR"
    ${If} $Role == "child"
        Call RepairChild
    ${EndIf}

    ClearErrors
    FileOpen $0 "$INSTDIR\$VersionDir\kotoyose-child.install" w
    FileClose $0
    ${If} $Role == "child"
        FileOpen $0 "$INSTDIR\$VersionDir\bin\child-build-id" w
        FileWrite $0 "${BUILD_ID}"
        FileClose $0
    ${EndIf}
    ${If} ${Errors}
        Call AbortInstall
    ${EndIf}
    WriteUninstaller "$INSTDIR\Uninstall.exe"
    ${If} $Role == "host"
        WriteRegStr HKCU "${ARP}" "DisplayName" "Kotoyose"
    ${Else}
        WriteRegStr HKCU "${ARP}" "DisplayName" "${PRODUCT}"
    ${EndIf}
    WriteRegStr HKCU "${ARP}" "Role" "$Role"
    WriteRegStr HKCU "${ARP}" "InstallLocation" "$INSTDIR"
    WriteRegStr HKCU "${ARP}" "InstallRoot" "$INSTDIR"
    WriteRegStr HKCU "${ARP}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
    WriteRegStr HKCU "${ARP}" "DisplayIcon" '"$INSTDIR\Uninstall.exe",0'
    WriteRegDWORD HKCU "${ARP}" "NoModify" 1
    WriteRegDWORD HKCU "${ARP}" "NoRepair" 1
    ${If} ${Errors}
        Call AbortInstall
    ${EndIf}
    WriteRegStr HKCU "${ARP}" "InstalledBuildDirectory" "$VersionDir"
    ${If} ${Errors}
        Call AbortInstall
    ${EndIf}
    StrCpy $UpdateSelected "1"
    WriteRegStr HKCU "${ARP}" "DisplayVersion" "${PRODUCT_VERSION}"
    ${If} ${Errors}
        Call AbortInstall
    ${EndIf}
    ; After UpdateSelected, so RollbackUpdate restores it.
    WriteRegDWORD HKCU "${ARP}" "DesktopApp" $DesktopWanted
    ${If} ${Errors}
        Call AbortInstall
    ${EndIf}
    StrCpy $1 "off"
    ${If} $AppUpdate == "1"
        ${If} $PreviousRun != ""
            StrCpy $1 "on"
        ${EndIf}
    ${ElseIf} ${SectionIsSelected} ${SEC_AUTOSTART}
        StrCpy $1 "on"
    ${EndIf}
    ${If} $Role == "host"
        Call RegisterHost
    ${Else}
        Call RegisterChild
    ${EndIf}
    ${If} $0 != 0
        !insertmacro SetupLog "autostart: status=$0"
        DetailPrint "Could not change start at sign-in ($0)."
        MessageBox MB_ICONEXCLAMATION|MB_OK "Could not change start at sign-in (status: $0). Check it from the Kotoyose icon in the taskbar corner." /SD IDOK
        ${If} $AppUpdate != "1"
            SetErrorLevel 2
        ${EndIf}
    ${Else}
        !insertmacro SetupLog "autostart: ok ($1)"
    ${EndIf}
    Call RemoveOtherRole
    SetOutPath "$INSTDIR\$VersionDir\bin"
    ClearErrors
    ${If} $AppUpdate == "1"
        ${If} $Role == "child"
            ${If} ${FileExists} "$SMPROGRAMS\${PRODUCT}.lnk"
                CopyFiles /SILENT "$SMPROGRAMS\${PRODUCT}.lnk" "$PLUGINSDIR"
            ${EndIf}
            CreateShortCut "$SMPROGRAMS\${PRODUCT}.pending.lnk" "${BACKGROUND}"
            ${If} ${Errors}
                !insertmacro SetupLog "shortcut: create_failed"
                Call AbortInstall
            ${EndIf}
            System::Call 'kernel32::MoveFileExW(w "$SMPROGRAMS\${PRODUCT}.pending.lnk", w "$SMPROGRAMS\${PRODUCT}.lnk", i 1) i .r0'
            ${If} $0 == 0
                !insertmacro SetupLog "shortcut: move_failed"
                Call AbortInstall
            ${EndIf}
            StrCpy $UpdateShortcut "1"
        ${EndIf}
        ; Kotoyose.lnk opens the Desktop app. On a Host without it, the browser.
        ${If} $DesktopWanted == "1"
        ${OrIf} $Role == "host"
            StrCpy $DesktopArguments ""
            ${If} $DesktopWanted == "1"
                Call InstallLauncher
            ${Else}
                StrCpy $DesktopTarget "${HOST_EXE}"
                StrCpy $DesktopArguments "--open"
            ${EndIf}
            ${If} ${FileExists} "$SMPROGRAMS\Kotoyose.lnk"
                CopyFiles /SILENT "$SMPROGRAMS\Kotoyose.lnk" "$PLUGINSDIR"
            ${EndIf}
            ; The shortcut's working folder is the install root, not a version folder.
            SetOutPath "$INSTDIR"
            ClearErrors
            CreateShortCut "$SMPROGRAMS\Kotoyose.pending.lnk" "$DesktopTarget" "$DesktopArguments"
            ${If} ${Errors}
                !insertmacro SetupLog "desktop_shortcut: create_failed"
                Call AbortInstall
            ${EndIf}
            ${If} $DesktopWanted == "1"
                StrCpy $R0 "$SMPROGRAMS\Kotoyose.pending.lnk"
                Call TagDesktopShortcut
            ${EndIf}
            System::Call 'kernel32::MoveFileExW(w "$SMPROGRAMS\Kotoyose.pending.lnk", w "$SMPROGRAMS\Kotoyose.lnk", i 1) i .r0'
            ${If} $0 == 0
                !insertmacro SetupLog "desktop_shortcut: move_failed"
                Call AbortInstall
            ${EndIf}
            StrCpy $UpdateDesktopShortcut "1"
        ${EndIf}
        Delete "$INSTDIR\$VersionDir\kotoyose-child.pending"
        ${If} ${Errors}
            !insertmacro SetupLog "pending: delete_failed"
            Call AbortInstall
        ${EndIf}
        !insertmacro SetupLog "install_section: done"
    ${Else}
        ${If} $Role == "child"
            CreateShortCut "$SMPROGRAMS\${PRODUCT}.lnk" "${BACKGROUND}"
        ${EndIf}
        ${If} $DesktopWanted == "1"
            Call InstallLauncher
            CreateShortCut "$SMPROGRAMS\Kotoyose.lnk" "$DesktopTarget"
            StrCpy $R0 "$SMPROGRAMS\Kotoyose.lnk"
            Call TagDesktopShortcut
        ${ElseIf} $PreviousDesktop == 1
            ; The earlier setup had the component on and this one does not: take it out. StopDesktop has
            ; already closed the window. The previous version folder holds the copy the shortcut used.
            Delete "$SMPROGRAMS\Kotoyose.lnk"
            Delete "${DESKTOP_LAUNCHER}"
            DeleteRegValue HKCU "${RUN}" "KotoyoseDesktop"
            Delete "$INSTDIR\$VersionDir\bin\kotoyose-desktop.exe"
            Delete "$INSTDIR\$VersionDir\bin\WebView2Loader.dll"
            ${If} $PreviousVersion != ""
                Delete "$INSTDIR\$PreviousVersion\bin\kotoyose-desktop.exe"
                Delete "$INSTDIR\$PreviousVersion\bin\WebView2Loader.dll"
            ${EndIf}
        ${EndIf}
        ${If} $Role == "host"
        ${AndIf} $DesktopWanted != "1"
            SetOutPath "$INSTDIR"
            CreateShortCut "$SMPROGRAMS\Kotoyose.lnk" "${HOST_EXE}" "--open"
        ${EndIf}
        !insertmacro SetupLog "install_section: done desktop=$DesktopWanted"
    ${EndIf}
SectionEnd

Function un.onInit
    SetShellVarContext current
    SetRegView 64
    ReadRegStr $VersionDir HKCU "${ARP}" "InstalledBuildDirectory"
    ${If} $VersionDir == ""
        StrCpy $VersionDir "${PRODUCT_VERSION}"
    ${EndIf}
    IfFileExists "$INSTDIR\$VersionDir\kotoyose-child.install" +3
        SetErrorLevel 1
        Abort
    !insertmacro AcquireSetupMutex
    ReadRegStr $Role HKCU "${ARP}" "Role"
    !insertmacro ApplyRole
    StrCpy $ShutdownRoot "$INSTDIR"
    Call un.StopChild
    Call un.StopHost
FunctionEnd

!macro RemoveInstalledFolder NAME
    ${If} ${FileExists} "$INSTDIR\$1\${NAME}"
        RMDir /r "$INSTDIR\$1\${NAME}"
    ${EndIf}
!macroend

Section "un.Program files" UN_SEC_BASE
    SectionIn RO
    Call un.StopChild
    Call un.StopHost
    Call un.StopDesktop
    SetOutPath "$LOCALAPPDATA"
    ; Remove marked versions and older versions identified by their app executables.
    FindFirst $0 $1 "$INSTDIR\*"
    ${DoWhile} $1 != ""
        ${If} $1 != "."
        ${AndIf} $1 != ".."
        ${AndIf} ${FileExists} "$INSTDIR\$1\*"
            Call un.RemoveVersion
        ${EndIf}
        FindNext $0 $1
    ${Loop}
    FindClose $0
    Delete "$INSTDIR\Uninstall.exe"
    Delete "${DESKTOP_LAUNCHER}"
    Delete "$INSTDIR\KotoyoseDesktop.new.exe"
    RMDir "$INSTDIR"
    ReadRegStr $0 HKCU "${ARP}" "InstallRoot"
    ${If} $0 == $INSTDIR
        DeleteRegValue HKCU "${RUN}" "KotoyoseChild"
        DeleteRegValue HKCU "${RUN}" "KotoyoseHost"
        ; Start at sign-in of the Desktop app, set in its own setup screen.
        DeleteRegValue HKCU "${RUN}" "KotoyoseDesktop"
        Delete "$SMPROGRAMS\${PRODUCT}.lnk"
        Delete "$SMPROGRAMS\Kotoyose.lnk"
        ; Deleting the key also removes DesktopApp.
        DeleteRegKey HKCU "${ARP}"
    ${EndIf}
SectionEnd

Function un.RemoveVersion
    System::Call 'kernel32::GetFileAttributesW(w "$INSTDIR\$1") i .r2'
    IntOp $2 $2 & 0x400 ; FILE_ATTRIBUTE_REPARSE_POINT
    ${If} $2 != 0
        Return
    ${EndIf}
    ${If} ${FileExists} "$INSTDIR\$1\kotoyose-child.install"
    ${OrIf} ${FileExists} "$INSTDIR\$1\kotoyose-child.pending"
    ${OrIf} ${FileExists} "$INSTDIR\$1\bin\kotoyose-child-app.exe"
    ${OrIf} ${FileExists} "$INSTDIR\$1\bin\kotoyose-child-background.exe"
    ${OrIf} ${FileExists} "$INSTDIR\$1\bin\kotoyose-desktop.exe"
            ClearErrors
            !insertmacro RemoveInstalledFolder "bin"
            !insertmacro RemoveInstalledFolder "python"
            !insertmacro RemoveInstalledFolder "licenses"
            ${If} ${Errors}
                FindClose $0
                MessageBox MB_ICONSTOP|MB_OK "Could not remove the program files. Exit Kotoyose and try again." /SD IDOK
                SetErrorLevel 1
                Abort
            ${EndIf}
            Delete "$INSTDIR\$1\kotoyose-child.install"
            Delete "$INSTDIR\$1\kotoyose-child.pending"
            RMDir "$INSTDIR\$1"
    ${EndIf}
FunctionEnd

; The state folder also holds the Desktop app's WebView2 profile (the saved sign-in). msedgewebview2.exe
; can keep it open for a moment after the window closes, so retry a few times before giving up.
Section /o "un.App settings and logs" UN_SEC_STATE
    StrCpy $R1 0
    ${Do}
        ClearErrors
        RMDir /r "$LOCALAPPDATA\kotoyose-child"
        ${IfNot} ${Errors}
            ${ExitDo}
        ${EndIf}
        IntOp $R1 $R1 + 1
        ${If} $R1 >= 10
            ${ExitDo}
        ${EndIf}
        Sleep 1000
    ${Loop}
    ${If} ${Errors}
        ; Keep a trace for /S, where the message box is skipped.
        CreateDirectory "$LOCALAPPDATA\kotoyose-child\logs"
        !insertmacro SetupLog "uninstall: could not remove $LOCALAPPDATA\kotoyose-child"
        DetailPrint "Could not remove $LOCALAPPDATA\kotoyose-child."
        MessageBox MB_ICONEXCLAMATION|MB_OK "Setup could not remove all settings and logs, including the Desktop app's saved sign-in (its WebView2 profile). Some files are still in use. Close any Microsoft Edge WebView2 process, then delete $LOCALAPPDATA\kotoyose-child yourself." /SD IDOK
        SetErrorLevel 2
    ${EndIf}
SectionEnd

; Everything the Host keeps: the database with the chats, the key of the saved secrets, host.env and the logs.
Section /o "un.Chats and all data of the Host" UN_SEC_HOST
    ; The work folder can hold links to folders elsewhere. rmdir removes a link itself. RMDir /r could empty its target.
    ${If} ${FileExists} "$LOCALAPPDATA\kotoyose\*"
        nsExec::Exec '"$SYSDIR\cmd.exe" /D /S /C "rmdir /S /Q "$LOCALAPPDATA\kotoyose""'
        Pop $0
    ${EndIf}
    ${If} ${FileExists} "$LOCALAPPDATA\kotoyose\*"
        DetailPrint "Could not remove $LOCALAPPDATA\kotoyose."
        MessageBox MB_ICONEXCLAMATION|MB_OK "Setup could not remove all data of the Host. Delete $LOCALAPPDATA\kotoyose yourself." /SD IDOK
        SetErrorLevel 2
    ${EndIf}
SectionEnd

!insertmacro MUI_UNFUNCTION_DESCRIPTION_BEGIN
    !insertmacro MUI_DESCRIPTION_TEXT ${UN_SEC_BASE} "Removes the app and its installed runtimes."
    !insertmacro MUI_DESCRIPTION_TEXT ${UN_SEC_STATE} "Also removes the Child's enrollment, policy, settings and logs, and the Desktop app's saved sign-in (its WebView2 profile)."
    !insertmacro MUI_DESCRIPTION_TEXT ${UN_SEC_HOST} "Also deletes every chat, setting and saved secret of the Host on this PC, and the files in its work folder. This cannot be undone."
!insertmacro MUI_UNFUNCTION_DESCRIPTION_END
