; What Setup and the uninstaller say, in English and Japanese. A text used in setup.nsi is written here with both.
; The Child's own screens are in English, so the names of their buttons and pages stay English.
!macro Text NAME ENGLISH JAPANESE
    LangString ${NAME} ${LANG_ENGLISH} "${ENGLISH}"
    LangString ${NAME} ${LANG_JAPANESE} "${JAPANESE}"
!macroend

!insertmacro Text WELCOME_TEXT "Setup will guide you through the installation of Kotoyose.$\r$\n$\r$\nClick Next to continue." \
    "Kotoyose をこの PC にインストールします。$\r$\n$\r$\n「次へ」をクリックしてください。"
!insertmacro Text FINISH_LAUNCH "Launch now" \
    "今すぐ開く"
!insertmacro Text FINISH_CHILD "Setup has installed Kotoyose Child. Launch now opens Settings, where you can add providers." \
    "Kotoyose Child をインストールしました。「今すぐ開く」で設定の画面が開きます。使う AI ツールはそこで追加できます。"
!insertmacro Text FINISH_HOST "Kotoyose is installed. Launch now opens it. Later, open it from the Start menu, or from its icon in the taskbar corner." \
    "Kotoyose をインストールしました。「今すぐ開く」で画面が開きます。次からは、スタートメニューか、タスクバーの右端のアイコンから開けます。"
!insertmacro Text FINISH_RUNTIME_FAILED "The runtime check failed. Run Setup again. Providers marked Needs reinstall can also be repaired in Providers once the runtime is ready." \
    "動作の確認に失敗しました。セットアップをもう一度実行してください。直った後は、Needs reinstall と出ている AI ツールを Providers の画面で直せます。"
!insertmacro Text PROVIDERS_REINSTALL "When Kotoyose Child starts, it tries to reinstall previously installed providers allowed by your child policy. You can repair the others in Providers." \
    "Kotoyose Child は起動すると、前に入れていた AI ツールのうち、この PC で許可しているものを入れ直します。ほかは Providers の画面で直せます。"
!insertmacro Text SEC_AUTOSTART_NAME "Start at sign-in" \
    "サインイン時に起動"
!insertmacro Text SEC_DESKTOP_NAME "Desktop app" \
    "デスクトップアプリ"
!insertmacro Text PARTS_TITLE "Choose Components" \
    "入れるもの"
!insertmacro Text PARTS_SUBTITLE "Choose what to install." \
    "インストールするものを選んでください。"
!insertmacro Text PARTS_TEXT "Check what you want to install. Click Next to continue." \
    "入れるものにチェックを付けて、「次へ」をクリックしてください。"
!insertmacro Text PARTS_LIST "Install:" \
    "インストール:"
!insertmacro Text SEC_BASE_INFO "The programs that Kotoyose needs." \
    "Kotoyose の本体です。"
!insertmacro Text SEC_AUTOSTART_INFO "Starts Kotoyose in the taskbar corner when you sign in to Windows." \
    "Windows にサインインすると自動で起動し、タスクバーの右端に常駐します。"
!insertmacro Text SEC_DESKTOP_INFO "Opens Kotoyose in its own window. Needs the WebView2 Runtime." \
    "ブラウザの代わりに専用の画面で開きます。WebView2 Runtime が必要です。"
!insertmacro Text SETUP_RUNNING "Another setup or uninstall is already running." \
    "別のセットアップかアンインストールが動いています。"
!insertmacro Text CHILD_UNKNOWN "Setup could not check whether Kotoyose Child is running (Win32 error $1). Check access to the child state folder, then try again." \
    "Kotoyose Child が動いているか確認できませんでした (Win32 エラー $1)。$LOCALAPPDATA\kotoyose-child フォルダを開けるか確かめて、もう一度試してください。"
!insertmacro Text CHILD_CLOSE "Kotoyose Child is running. Close it and continue?" \
    "Kotoyose Child が動いています。終了して続けますか？"
!insertmacro Text CHILD_HELPER_FAILED "Setup could not start the close helper (nsExec $0). Exit Kotoyose Child from the system tray or allow stop-child.exe, then try again." \
    "終了用のプログラムを起動できませんでした (nsExec $0)。タスクバーの右端のアイコンから Kotoyose Child を終了するか、stop-child.exe の実行を許可して、もう一度試してください。"
!insertmacro Text CHILD_HELPER_TIMEOUT "The close helper timed out (nsExec $0). Exit Kotoyose Child from the system tray, then try again." \
    "Kotoyose Child が時間内に終了しませんでした (nsExec $0)。タスクバーの右端のアイコンから終了して、もう一度試してください。"
!insertmacro Text CHILD_CLOSE_FAILED "Setup could not close Kotoyose Child (helper exit code $0). Exit it from the system tray, then try again." \
    "Kotoyose Child を終了できませんでした (終了コード $0)。タスクバーの右端のアイコンから終了して、もう一度試してください。"
!insertmacro Text DESKTOP_UNKNOWN "Could not check whether the Kotoyose desktop window is open ($0). Continuing." \
    "デスクトップアプリが開いているか確認できませんでした ($0)。このまま続けます。"
!insertmacro Text DESKTOP_CLOSE "The Kotoyose desktop window is open. Close it and continue?" \
    "Kotoyose のデスクトップアプリが開いています。閉じて続けますか？"
!insertmacro Text DESKTOP_CLOSE_FAILED "Setup could not close the Kotoyose desktop window. Close it, then try again." \
    "Kotoyose のデスクトップアプリを閉じられませんでした。閉じてから、もう一度試してください。"
!insertmacro Text DESKTOP_CLOSE_SKIPPED "Could not close the Kotoyose desktop window ($0). Continuing." \
    "デスクトップアプリを閉じられませんでした ($0)。このまま続けます。"
!insertmacro Text HOST_CLOSE "Kotoyose is running. Close it and continue? Running chats and commands stop." \
    "Kotoyose が動いています。終了して続けますか？実行中の会話とコマンドは止まります。"
!insertmacro Text HOST_UNKNOWN "Setup could not check whether Kotoyose is running ($0). Exit it from its icon in the taskbar corner, then try again." \
    "Kotoyose が動いているか確認できませんでした ($0)。タスクバーの右端のアイコンから終了して、もう一度試してください。"
!insertmacro Text HOST_CLOSE_FAILED "Setup could not close Kotoyose ($0). Exit it from its icon in the taskbar corner, then try again." \
    "Kotoyose を終了できませんでした ($0)。タスクバーの右端のアイコンから終了して、もう一度試してください。"
!insertmacro Text ROLE_INVALID "/ROLE must be host or child." \
    "/ROLE には host か child を指定してください。"
!insertmacro Text ROLE_TITLE "How will you use this PC?" \
    "この PC の使い方"
!insertmacro Text ROLE_SUBTITLE "One machine runs Kotoyose. Others can connect to it." \
    "Kotoyose を動かすマシンは 1 台です。ほかのマシンは、そこにつなげます。"
!insertmacro Text ROLE_HOST "&Run Kotoyose on this PC (Host)" \
    "この PC で Kotoyose を動かす (Host)(&R)"
!insertmacro Text ROLE_HOST_INFO "Choose this for your first PC, or your only one." \
    "初めての PC や、1 台だけで使うときはこちらです。"
!insertmacro Text ROLE_CHILD "&Connect this PC to another machine that runs Kotoyose (Child)" \
    "ほかのマシンの Kotoyose に、この PC をつなぐ (Child)(&C)"
!insertmacro Text ROLE_CHILD_INFO "The other machine can then work on this PC. You need an enrollment code from it." \
    "つないだマシンから、この PC で作業できるようになります。つなぐ先で発行した登録コードが必要です。"
!insertmacro Text ROLE_TO_HOST "This PC is set up as a Child now. Setup replaces it with the Host. The Child's settings are kept." \
    "この PC は今、Child として使っています。続けると Host に切り替わります。Child の設定は残ります。"
!insertmacro Text ROLE_TO_CHILD "This PC is set up as the Host now. Setup replaces it with a Child. Your chats and settings are kept, but you cannot open them until you install the Host again." \
    "この PC は今、Host として使っています。続けると Child に切り替わります。会話と設定は残りますが、もう一度 Host を入れるまで開けません。"
!insertmacro Text NEEDS_X64 "Kotoyose requires Windows 11 x64." \
    "Kotoyose には Windows 11 (x64) が必要です。"
!insertmacro Text EXEC_FALLBACK "nsExec could not start the command ($0); falling back to ExecWait." \
    "nsExec でコマンドを起動できませんでした ($0)。ExecWait で実行します。"
!insertmacro Text LAUNCHER_MISSING "Could not install the Desktop app launcher. The Start menu opens this version directly." \
    "デスクトップアプリの起動用プログラムを入れられませんでした。スタートメニューからは、この版を直接開きます。"
!insertmacro Text LAUNCHER_MISSING_BOX "Could not install the Desktop app launcher, so the Start menu opens this version directly. A taskbar pin would stop working after an update. Run Setup again to repair it." \
    "デスクトップアプリの起動用プログラムを入れられなかったので、スタートメニューからは、この版を直接開きます。タスクバーに留めたアイコンは、更新すると動かなくなります。直すには、セットアップをもう一度実行してください。"
!insertmacro Text DIR_TEXT "Setup will install Kotoyose in this folder. To use another one, click Browse. Click Install to start." \
    "このフォルダにインストールします。変えるときは「参照」をクリックしてください。「インストール」をクリックすると始まります。"
!insertmacro Text DIR_ROOT "Choose a folder inside the drive. Setup cannot install in the drive root." \
    "ドライブの直下にはインストールできません。フォルダを選んでください。"
!insertmacro Text DIR_OTHER "Kotoyose is already installed in $OtherRoot.$\r$\n$\r$\nYes uses that folder.$\r$\nNo uninstalls it, then installs in the folder you chose.$\r$\nCancel closes Setup." \
    "Kotoyose は $OtherRoot にインストール済みです。$\r$\n$\r$\n「はい」: そのフォルダを使います。$\r$\n「いいえ」: 今あるものをアンインストールし、選んだフォルダに入れます。$\r$\n「キャンセル」: セットアップを終了します。"
!insertmacro Text DIR_NO_UNINSTALLER "The existing installation has no uninstaller. Remove it from $OtherRoot, then run Setup again." \
    "今入っている Kotoyose に、アンインストーラーがありません。$OtherRoot から削除して、セットアップをもう一度実行してください。"
!insertmacro Text DIR_RACE "Another setup started while the existing installation was being removed." \
    "今ある Kotoyose を削除している間に、別のセットアップが始まりました。"
!insertmacro Text DIR_UNINSTALL_FAILED "Could not uninstall the existing installation. Remove it from Windows Settings, then run Setup again." \
    "今入っている Kotoyose をアンインストールできませんでした。Windows の設定から削除して、セットアップをもう一度実行してください。"
!insertmacro Text DIR_LONG "The installation path may exceed Windows path limits for application files." \
    "インストール先が長く、Windows のパスの長さの上限を超えるファイルが出る可能性があります。"
!insertmacro Text DIR_LONG_ASK "Program files may exceed Windows path limits in this folder. Long paths stay under Windows' own setting. Choose No to pick a shorter path, or Yes to continue." \
    "このフォルダでは、Windows のパスの長さの上限を超えるファイルが出る可能性があります。このまま続けますか？「いいえ」を選ぶと、短いフォルダを選び直せます。"
!insertmacro Text RUNTIME_CHECK "Checking the Pure Rust runtime." \
    "動作を確認しています。"
!insertmacro Text RUNTIME_FAILED "The runtime check failed ($0)." \
    "動作の確認に失敗しました ($0)。"
!insertmacro Text RUNTIME_FAILED_BOX "The app was installed, but its runtime check failed (status: $0). See repair.log in the child log folder (default: $LOCALAPPDATA\kotoyose-child\logs\repair.log). Run Setup again or run kotoyose-child-app.exe repair from the installed bin folder." \
    "インストールはできましたが、動作の確認に失敗しました (コード: $0)。記録は repair.log にあります (既定の場所: $LOCALAPPDATA\kotoyose-child\logs\repair.log)。セットアップをもう一度実行するか、インストール先の bin フォルダで kotoyose-child-app.exe repair を実行してください。"
!insertmacro Text AUTOSTART_ON "Registered start at sign-in directly." \
    "サインイン時の起動を直接登録しました。"
!insertmacro Text AUTOSTART_OFF "Removed start at sign-in directly." \
    "サインイン時の起動の登録を直接外しました。"
!insertmacro Text AUTOSTART_FAILED "Could not change start at sign-in ($0)." \
    "サインイン時の起動を変更できませんでした ($0)。"
!insertmacro Text AUTOSTART_FAILED_BOX "Could not change start at sign-in (status: $0). Check it from the Kotoyose icon in the taskbar corner." \
    "サインイン時の起動を変更できませんでした (コード: $0)。タスクバーの右端の Kotoyose のアイコンから確かめてください。"
!insertmacro Text VERSION_FOLDER_EXISTS "This location already contains a folder named ${PRODUCT_VERSION}. Choose a different installation directory." \
    "この場所には、もう ${PRODUCT_VERSION} という名前のフォルダがあります。別の場所を選んでください。"
!insertmacro Text UN_CONFIRM_TEXT "Kotoyose will be uninstalled from this folder. Click Next to continue." \
    "このフォルダの Kotoyose をアンインストールします。「次へ」をクリックしてください。"
!insertmacro Text UN_PARTS_TITLE "Choose Components" \
    "削除するもの"
!insertmacro Text UN_PARTS_SUBTITLE "Choose what to remove." \
    "削除するものを選んでください。"
!insertmacro Text UN_PARTS_TEXT "Check what you want to remove. What you leave unchecked stays on this PC. Click Uninstall to start." \
    "削除するものにチェックを付けてください。付けないものは、この PC に残ります。「削除」をクリックすると始まります。"
!insertmacro Text UN_PARTS_LIST "Remove:" \
    "削除:"
!insertmacro Text UN_BUTTON "&Uninstall" \
    "削除(&U)"
!insertmacro Text UN_BASE_NAME "Program files" \
    "プログラム"
!insertmacro Text UN_STATE_NAME "App settings and logs" \
    "Child の設定と記録"
!insertmacro Text UN_HOST_NAME "Chats and all data of the Host" \
    "Host の会話とすべてのデータ"
!insertmacro Text UN_BASE_INFO "Removes the app and its installed runtimes." \
    "Kotoyose のプログラムを削除します。"
!insertmacro Text UN_STATE_INFO "Also removes the Child's settings and logs, and the Desktop app's saved sign-in." \
    "Child の登録、許可、設定、記録と、デスクトップアプリに保存したサインインの情報も削除します。"
!insertmacro Text UN_HOST_INFO "Also deletes every chat, setting, secret and work file of the Host. This cannot be undone." \
    "この PC の Host の会話、設定、保存した Secrets と、作業フォルダのファイルもすべて削除します。元に戻せません。"
!insertmacro Text UN_FILES_FAILED "Could not remove the program files. Exit Kotoyose and try again." \
    "プログラムを削除できませんでした。Kotoyose を終了して、もう一度試してください。"
!insertmacro Text UN_STATE_FAILED "Could not remove $LOCALAPPDATA\kotoyose-child." \
    "$LOCALAPPDATA\kotoyose-child を削除できませんでした。"
!insertmacro Text UN_STATE_FAILED_BOX "Setup could not remove all settings and logs, including the Desktop app's saved sign-in (its WebView2 profile). Some files are still in use. Close any Microsoft Edge WebView2 process, then delete $LOCALAPPDATA\kotoyose-child yourself." \
    "設定と記録の一部を削除できませんでした。デスクトップアプリに保存したサインインの情報も残っている可能性があります。使用中のファイルがあるので、Microsoft Edge WebView2 を終了してから、$LOCALAPPDATA\kotoyose-child を手で削除してください。"
!insertmacro Text UN_HOST_FAILED "Could not remove $LOCALAPPDATA\kotoyose." \
    "$LOCALAPPDATA\kotoyose を削除できませんでした。"
!insertmacro Text UN_HOST_FAILED_BOX "Setup could not remove all data of the Host. Delete $LOCALAPPDATA\kotoyose yourself." \
    "Host のデータの一部を削除できませんでした。$LOCALAPPDATA\kotoyose を手で削除してください。"
