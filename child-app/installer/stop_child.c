#define WIN32_LEAN_AND_MEAN
#define COBJMACROS
#include <windows.h>
#include <tlhelp32.h>
#include <wchar.h>
#include <objbase.h>
#include <shobjidl.h>
#include <propsys.h>
#include <initguid.h>
#include <propkey.h>

enum { LOCK_FREE, LOCK_HELD, LOCK_UNKNOWN };
enum { PATH_CAPACITY = 4096, GRACE_MS = 15000, FORCE_MS = 5000 };
typedef wchar_t Path[PATH_CAPACITY];

static const wchar_t app[] = L"\\bin\\kotoyose-child-app.exe";
static const wchar_t background[] = L"\\bin\\kotoyose-child-background.exe";
static const wchar_t python[] = L"\\python\\python.exe";
static const wchar_t desktop[] = L"\\bin\\kotoyose-desktop.exe";

typedef struct {
    Path app, background, python;
} Installation;

static int lock_state(const wchar_t *path)
{
    HANDLE file = CreateFileW(path, GENERIC_READ | GENERIC_WRITE,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, NULL, OPEN_EXISTING, 0, NULL);
    if (file == INVALID_HANDLE_VALUE) {
        DWORD error = GetLastError();
        return error == ERROR_FILE_NOT_FOUND || error == ERROR_PATH_NOT_FOUND ? LOCK_FREE : LOCK_UNKNOWN;
    }
    BOOL locked = LockFile(file, 0, 0, 1, 0);
    DWORD error = GetLastError();
    if (locked) UnlockFile(file, 0, 0, 1, 0);
    CloseHandle(file);
    if (locked) return LOCK_FREE;
    return error == ERROR_LOCK_VIOLATION ? LOCK_HELD : LOCK_UNKNOWN;
}

static DWORD remaining(ULONGLONG deadline)
{
    ULONGLONG now = GetTickCount64();
    return now < deadline ? (DWORD)(deadline - now) : 0;
}

static int wait_for_lock(const wchar_t *lock, ULONGLONG deadline)
{
    int state;
    DWORD delay;
    while ((state = lock_state(lock)) == LOCK_HELD && (delay = remaining(deadline)) != 0)
        Sleep(delay < 100 ? delay : 100);
    return state;
}

static BOOL final_path(const wchar_t *path, BOOL directory, Path result)
{
    HANDLE file = CreateFileW(path, FILE_READ_ATTRIBUTES,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, NULL, OPEN_EXISTING,
        directory ? FILE_FLAG_BACKUP_SEMANTICS : 0, NULL);
    if (file == INVALID_HANDLE_VALUE) return FALSE;
    BY_HANDLE_FILE_INFORMATION info;
    DWORD size = 0;
    if (GetFileInformationByHandle(file, &info) &&
        ((info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0) == directory)
        size = GetFinalPathNameByHandleW(file, result, PATH_CAPACITY, FILE_NAME_NORMALIZED);
    CloseHandle(file);
    return size > 0 && size < PATH_CAPACITY;
}

static BOOL read_registry(const wchar_t *key, const wchar_t *name, Path value)
{
    DWORD bytes = sizeof(Path);
    return RegGetValueW(HKEY_CURRENT_USER, key, name, RRF_RT_REG_SZ, NULL, value, &bytes) == ERROR_SUCCESS;
}

static void installed_file(const wchar_t *root, const wchar_t *version,
    const wchar_t *suffix, Path target)
{
    Path expected, resolved;
    int size = swprintf(expected, PATH_CAPACITY, L"%ls\\%ls%ls", root, version, suffix);
    // The directory and executable must resolve to this slot under the install root.
    if (size > 0 && size < PATH_CAPACITY && final_path(expected, FALSE, resolved) &&
        wcscmp(expected, resolved) == 0)
        wcscpy(target, resolved);
}

static BOOL valid_version(const wchar_t *version)
{
    return version[0] >= L'0' && version[0] <= L'9' &&
        version[wcslen(version) - 1] != L'.' &&
        !version[wcsspn(version, L"0123456789.ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz-")];
}

static void installed_version(const wchar_t *root, const wchar_t *version, Installation *result)
{
    if (!valid_version(version)) return;
    installed_file(root, version, app, result->app);
    installed_file(root, version, background, result->background);
    installed_file(root, version, python, result->python);
}

static void run_version(const wchar_t *root, Installation *result)
{
    Path command, resolved;
    if (!read_registry(L"Software\\Microsoft\\Windows\\CurrentVersion\\Run", L"KotoyoseChild", command))
        return;
    const wchar_t *path = command;
    if (command[0] == L'"') {
        wchar_t *quote = wcschr(command + 1, L'"');
        if (!quote || quote[1]) return;
        *quote = L'\0';
        path++;
    }
    size_t length = wcslen(root);
    if (!final_path(path, FALSE, resolved) || wcsncmp(resolved, root, length) != 0 ||
        resolved[length] != L'\\')
        return;
    wchar_t *version = resolved + length + 1;
    wchar_t *suffix = wcschr(version, L'\\');
    if (!suffix || (wcscmp(suffix, app) != 0 && wcscmp(suffix, background) != 0)) return;
    *suffix = L'\0';
    installed_version(root, version, result);
}

static void request_quit(const wchar_t *exe, ULONGLONG deadline)
{
    wchar_t command[PATH_CAPACITY + 8];
    STARTUPINFOW startup = { .cb = sizeof(startup) };
    PROCESS_INFORMATION process;
    swprintf(command, ARRAYSIZE(command), L"\"%ls\" quit", exe);
    if (CreateProcessW(exe, command, NULL, NULL, FALSE, CREATE_NO_WINDOW,
        NULL, NULL, &startup, &process)) {
        CloseHandle(process.hThread);
        WaitForSingleObject(process.hProcess, remaining(deadline));
        CloseHandle(process.hProcess);
    }
}

typedef union {
    TOKEN_USER user;
    BYTE storage[sizeof(TOKEN_USER) + SECURITY_MAX_SID_SIZE];
} ProcessUser;

static BOOL process_user(HANDLE process, ProcessUser *user)
{
    HANDLE token;
    DWORD size;
    if (!OpenProcessToken(process, TOKEN_QUERY, &token)) return FALSE;
    BOOL found = GetTokenInformation(token, TokenUser, user, sizeof(*user), &size);
    CloseHandle(token);
    return found;
}

static void terminate_installed(const Installation installs[2], BOOL runtime, ULONGLONG deadline)
{
    ProcessUser owner;
    if (!process_user(GetCurrentProcess(), &owner)) return;
    HANDLE snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
    if (snapshot == INVALID_HANDLE_VALUE) return;
    PROCESSENTRY32W entry = { .dwSize = sizeof(entry) };
    for (BOOL found = Process32FirstW(snapshot, &entry); found && remaining(deadline);
        found = Process32NextW(snapshot, &entry)) {
        HANDLE process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | SYNCHRONIZE,
            FALSE, entry.th32ProcessID);
        if (!process) continue;
        Path path, image;
        DWORD size = PATH_CAPACITY;
        if (QueryFullProcessImageNameW(process, 0, path, &size) && final_path(path, FALSE, image)) {
            for (size_t i = 0; i < 2; i++) {
                const Installation *target = &installs[i];
                BOOL matches = runtime ? wcscmp(image, target->python) == 0 :
                    wcscmp(image, target->app) == 0 || wcscmp(image, target->background) == 0;
                if (matches) {
                    ProcessUser user;
                    // Identity checks and termination use the same handle, even if PIDs are reused.
                    if (process_user(process, &user) && EqualSid(user.user.User.Sid, owner.user.User.Sid) &&
                        TerminateProcess(process, 1))
                        WaitForSingleObject(process, remaining(deadline));
                    break;
                }
            }
        }
        CloseHandle(process);
    }
    CloseHandle(snapshot);
}

typedef struct {
    DWORD pid;
} WindowOwner;

// Only the main window: visible and without an owner. Hidden helper windows and dialogs stay alone.
static BOOL CALLBACK post_close(HWND window, LPARAM param)
{
    DWORD pid = 0;
    GetWindowThreadProcessId(window, &pid);
    if (pid == ((const WindowOwner *)param)->pid && IsWindowVisible(window) && !GetWindow(window, GW_OWNER))
        PostMessageW(window, WM_CLOSE, 0, 0);
    return TRUE;
}

// <root>\<version>\bin\kotoyose-desktop.exe, for any installed version folder: a window opened before
// an update keeps running from its older folder.
static BOOL desktop_image(const wchar_t *root, const wchar_t *image)
{
    size_t length = wcslen(root);
    if (wcsncmp(image, root, length) != 0 || image[length] != L'\\') return FALSE;
    Path version;
    const wchar_t *start = image + length + 1;
    const wchar_t *suffix = wcschr(start, L'\\');
    if (!suffix || wcscmp(suffix, desktop) != 0 || (size_t)(suffix - start) >= ARRAYSIZE(version)) return FALSE;
    wmemcpy(version, start, suffix - start);
    version[suffix - start] = L'\0';
    return valid_version(version);
}

enum { DESKTOP_MAX = MAXIMUM_WAIT_OBJECTS };
typedef struct {
    HANDLE process[DESKTOP_MAX];
    DWORD pid[DESKTOP_MAX];
    size_t count;
} DesktopProcesses;

static void release_desktops(DesktopProcesses *found)
{
    for (size_t i = 0; i < found->count; i++) CloseHandle(found->process[i]);
    found->count = 0;
}

// Open every desktop process of this user under the install root. Return LOCK_FREE when the search ran
// (the count may be zero) and LOCK_UNKNOWN when it could not.
// Process snapshots span all sessions, but EnumWindows only sees the windows of this session's desktop.
// A window in another session of the same user is found here and cannot be sent WM_CLOSE, so it ends up
// terminated after the grace period.
static int find_desktops(const wchar_t *install_root, DesktopProcesses *found)
{
    Path root;
    found->count = 0;
    if (!final_path(install_root, TRUE, root)) {
        DWORD error = GetLastError();
        // Nothing is installed in a folder that does not exist. Any other failure is not a "nothing to close".
        return error == ERROR_FILE_NOT_FOUND || error == ERROR_PATH_NOT_FOUND ? LOCK_FREE : LOCK_UNKNOWN;
    }
    // The root is compared as a prefix followed by a backslash, which a drive root (X:\) cannot satisfy.
    if (root[wcslen(root) - 1] == L'\\') return LOCK_UNKNOWN;
    ProcessUser owner;
    if (!process_user(GetCurrentProcess(), &owner)) return LOCK_UNKNOWN;
    HANDLE snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
    if (snapshot == INVALID_HANDLE_VALUE) return LOCK_UNKNOWN;
    int result = LOCK_FREE;
    PROCESSENTRY32W entry = { .dwSize = sizeof(entry) };
    for (BOOL next = Process32FirstW(snapshot, &entry); next; next = Process32NextW(snapshot, &entry)) {
        HANDLE process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | SYNCHRONIZE,
            FALSE, entry.th32ProcessID);
        if (!process) continue;
        Path path, image;
        DWORD size = PATH_CAPACITY;
        ProcessUser user;
        if (QueryFullProcessImageNameW(process, 0, path, &size) && final_path(path, FALSE, image) &&
            desktop_image(root, image) && process_user(process, &user) &&
            EqualSid(user.user.User.Sid, owner.user.User.Sid)) {
            if (found->count == DESKTOP_MAX) {
                CloseHandle(process);
                result = LOCK_UNKNOWN;
                break;
            }
            found->pid[found->count] = entry.th32ProcessID;
            found->process[found->count++] = process;
            continue;
        }
        CloseHandle(process);
    }
    CloseHandle(snapshot);
    if (result != LOCK_FREE) release_desktops(found);
    return result;
}

// LOCK_HELD when a desktop window is running, so Setup can ask before closing it.
static int check_desktop(const wchar_t *install_root)
{
    DesktopProcesses found;
    int result = find_desktops(install_root, &found);
    if (result == LOCK_FREE && found.count) result = LOCK_HELD;
    release_desktops(&found);
    return result;
}

// Ask each window to close, then terminate what stays after one shared grace period.
// Returns LOCK_FREE when none is left, LOCK_HELD when one survived.
static int close_desktop(const wchar_t *install_root)
{
    DesktopProcesses found;
    int result = find_desktops(install_root, &found);
    if (result != LOCK_FREE) return result;
    ULONGLONG deadline = GetTickCount64() + GRACE_MS;
    for (size_t i = 0; i < found.count; i++) {
        WindowOwner target = { found.pid[i] };
        EnumWindows(post_close, (LPARAM)&target);
    }
    BOOL stuck[DESKTOP_MAX] = {0};
    for (size_t i = 0; i < found.count; i++)
        stuck[i] = WaitForSingleObject(found.process[i], remaining(deadline)) != WAIT_OBJECT_0;
    deadline = GetTickCount64() + FORCE_MS;
    for (size_t i = 0; i < found.count; i++) {
        if (!stuck[i]) continue;
        TerminateProcess(found.process[i], 1);
        if (WaitForSingleObject(found.process[i], remaining(deadline)) != WAIT_OBJECT_0) result = LOCK_HELD;
    }
    release_desktops(&found);
    return result;
}

// Give a Start menu shortcut the AppUserModelID of the Desktop app: Windows shows its toasts and groups its
// taskbar button only with such a shortcut, and NSIS cannot set the property. The Desktop app repeats this at
// start-up, so a failure here is not fatal. LOCK_FREE means the property was saved.
static int set_aumid(const wchar_t *shortcut, const wchar_t *id)
{
    if (FAILED(CoInitializeEx(NULL, COINIT_APARTMENTTHREADED))) return LOCK_UNKNOWN;
    int result = LOCK_UNKNOWN;
    IShellLinkW *link = NULL;
    IPersistFile *file = NULL;
    IPropertyStore *store = NULL;
    if (SUCCEEDED(CoCreateInstance(&CLSID_ShellLink, NULL, CLSCTX_INPROC_SERVER, &IID_IShellLinkW, (void **)&link)) &&
        SUCCEEDED(IShellLinkW_QueryInterface(link, &IID_IPersistFile, (void **)&file)) &&
        SUCCEEDED(IPersistFile_Load(file, shortcut, STGM_READWRITE)) &&
        SUCCEEDED(IShellLinkW_QueryInterface(link, &IID_IPropertyStore, (void **)&store))) {
        // SetValue copies the string, so the variant only points at it and is not cleared.
        PROPVARIANT value = {0};
        value.vt = VT_LPWSTR;
        value.pwszVal = (wchar_t *)id;
        if (SUCCEEDED(IPropertyStore_SetValue(store, &PKEY_AppUserModel_ID, &value)) &&
            SUCCEEDED(IPropertyStore_Commit(store)) && SUCCEEDED(IPersistFile_Save(file, shortcut, TRUE)))
            result = LOCK_FREE;
    }
    if (store) IPropertyStore_Release(store);
    if (file) IPersistFile_Release(file);
    if (link) IShellLinkW_Release(link);
    CoUninitialize();
    return result;
}

static int close_child(const wchar_t *lock, const wchar_t *home, const wchar_t *install_root)
{
    int state = lock_state(lock);
    if (state != LOCK_HELD) return state;

    Path root, version;
    Installation installs[2] = {0};
    if (!final_path(install_root, TRUE, root) || root[wcslen(root) - 1] == L'\\') return LOCK_HELD;
    run_version(root, &installs[0]);
    const wchar_t *uninstall = L"Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\KotoyoseChild";
    if (read_registry(uninstall, L"InstalledBuildDirectory", version) ||
        read_registry(uninstall, L"DisplayVersion", version))
        installed_version(root, version, &installs[1]);

    if (!SetEnvironmentVariableW(L"KOTOYOSE_CHILD_HOME", home)) return LOCK_UNKNOWN;
    ULONGLONG deadline = GetTickCount64() + GRACE_MS;
    for (size_t i = 0; i < ARRAYSIZE(installs) && remaining(deadline); i++) {
        if (installs[i].app[0] && (i == 0 || wcscmp(installs[0].app, installs[i].app) != 0)) {
            state = lock_state(lock);
            if (state != LOCK_HELD) return state;
            request_quit(installs[i].app, deadline);
        }
    }
    state = wait_for_lock(lock, deadline);
    if (state != LOCK_HELD) return state;

    deadline = GetTickCount64() + FORCE_MS;
    terminate_installed(installs, FALSE, deadline);
    terminate_installed(installs, TRUE, deadline);
    return wait_for_lock(lock, deadline);
}

int wmain(int argc, wchar_t **argv)
{
    if (argc == 3 && wcscmp(argv[1], L"check-desktop") == 0) return check_desktop(argv[2]);
    if (argc == 3 && wcscmp(argv[1], L"close-desktop") == 0) return close_desktop(argv[2]);
    if (argc == 4 && wcscmp(argv[1], L"set-aumid") == 0) return set_aumid(argv[2], argv[3]);
    if (argc != 4 || wcscmp(argv[1], L"close") != 0) return LOCK_UNKNOWN;
    Path lock;
    int size = swprintf(lock, PATH_CAPACITY, L"%ls\\instance.lock", argv[2]);
    if (size <= 0 || size >= PATH_CAPACITY) return LOCK_UNKNOWN;
    return close_child(lock, argv[2], argv[3]);
}
