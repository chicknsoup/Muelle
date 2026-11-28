// ==WindhawkMod==
// @id              muelle-genie-sync
// @name            Muelle Genie Pre-Minimize Sync
// @description     Notifies Muelle synchronously right before a window minimizes so the genie stand-in appears with zero flicker.
// @version         1.1.0
// @author          Muelle
// @include         *
// @exclude         muelle.exe
// @exclude         muelle-settings.exe
// @exclude         csrss.exe
// @exclude         wininit.exe
// @exclude         winlogon.exe
// @exclude         services.exe
// @exclude         lsass.exe
// @exclude         dwm.exe
// ==/WindhawkMod==

#include <windows.h>

static UINT g_prepareMinimizeMsg = 0;
static thread_local bool g_notifying = false;

static bool IsMinimizeCmd(int nCmdShow) {
    return nCmdShow == SW_MINIMIZE ||
           nCmdShow == SW_SHOWMINIMIZED ||
           nCmdShow == SW_SHOWMINNOACTIVE ||
           nCmdShow == SW_FORCEMINIMIZE;
}

static void NotifyMuelleBeforeMinimize(HWND hWnd) {
    if (g_notifying || !hWnd || !IsWindow(hWnd)) {
        return;
    }
    // Only top-level visible non-minimized app windows.
    if (GetAncestor(hWnd, GA_ROOT) != hWnd || !IsWindowVisible(hWnd) || IsIconic(hWnd)) {
        return;
    }
    LONG_PTR exStyle = GetWindowLongPtrW(hWnd, GWL_EXSTYLE);
    if (exStyle & WS_EX_TOOLWINDOW) {
        return;
    }
    HWND dock = FindWindowW(L"MuelleWindow", nullptr);
    if (!dock || dock == hWnd) {
        return;
    }
    if (g_prepareMinimizeMsg == 0) {
        g_prepareMinimizeMsg = RegisterWindowMessageW(L"Muelle.PrepareMinimize");
    }
    if (g_prepareMinimizeMsg == 0) {
        return;
    }
    g_notifying = true;
    DWORD_PTR result = 0;
    SendMessageTimeoutW(
        dock,
        g_prepareMinimizeMsg,
        reinterpret_cast<WPARAM>(hWnd),
        0,
        SMTO_ABORTIFHUNG | SMTO_NORMAL,
        200,
        &result);
    g_notifying = false;
}

using NtUserShowWindow_t = BOOL(WINAPI*)(HWND hWnd, int nCmdShow);
static NtUserShowWindow_t NtUserShowWindow_Original = nullptr;

static BOOL WINAPI NtUserShowWindow_Hook(HWND hWnd, int nCmdShow) {
    if (IsMinimizeCmd(nCmdShow)) {
        NotifyMuelleBeforeMinimize(hWnd);
    }
    return NtUserShowWindow_Original(hWnd, nCmdShow);
}

using ShowWindow_t = decltype(&ShowWindow);
static ShowWindow_t ShowWindow_Original = nullptr;

static BOOL WINAPI ShowWindow_Hook(HWND hWnd, int nCmdShow) {
    if (IsMinimizeCmd(nCmdShow)) {
        NotifyMuelleBeforeMinimize(hWnd);
    }
    return ShowWindow_Original(hWnd, nCmdShow);
}

using ShowWindowAsync_t = decltype(&ShowWindowAsync);
static ShowWindowAsync_t ShowWindowAsync_Original = nullptr;

static BOOL WINAPI ShowWindowAsync_Hook(HWND hWnd, int nCmdShow) {
    if (IsMinimizeCmd(nCmdShow)) {
        NotifyMuelleBeforeMinimize(hWnd);
    }
    return ShowWindowAsync_Original(hWnd, nCmdShow);
}

using DefWindowProcW_t = decltype(&DefWindowProcW);
static DefWindowProcW_t DefWindowProcW_Original = nullptr;

static LRESULT WINAPI DefWindowProcW_Hook(HWND hWnd, UINT Msg, WPARAM wParam, LPARAM lParam) {
    if (Msg == WM_SYSCOMMAND && (wParam & 0xFFF0) == SC_MINIMIZE) {
        NotifyMuelleBeforeMinimize(hWnd);
    }
    return DefWindowProcW_Original(hWnd, Msg, wParam, lParam);
}

using CloseWindow_t = decltype(&CloseWindow);
static CloseWindow_t CloseWindow_Original = nullptr;

static BOOL WINAPI CloseWindow_Hook(HWND hWnd) {
    NotifyMuelleBeforeMinimize(hWnd);
    return CloseWindow_Original(hWnd);
}

BOOL Wh_ModInit() {
    g_prepareMinimizeMsg = RegisterWindowMessageW(L"Muelle.PrepareMinimize");

    if (HMODULE win32u = GetModuleHandleW(L"win32u.dll")) {
        if (void* fn = reinterpret_cast<void*>(GetProcAddress(win32u, "NtUserShowWindow"))) {
            Wh_SetFunctionHook(
                fn,
                reinterpret_cast<void*>(NtUserShowWindow_Hook),
                reinterpret_cast<void**>(&NtUserShowWindow_Original));
        }
    }

    HMODULE user32 = GetModuleHandleW(L"user32.dll");
    if (!user32) {
        return FALSE;
    }

    Wh_SetFunctionHook(
        reinterpret_cast<void*>(GetProcAddress(user32, "ShowWindow")),
        reinterpret_cast<void*>(ShowWindow_Hook),
        reinterpret_cast<void**>(&ShowWindow_Original));

    Wh_SetFunctionHook(
        reinterpret_cast<void*>(GetProcAddress(user32, "ShowWindowAsync")),
        reinterpret_cast<void*>(ShowWindowAsync_Hook),
        reinterpret_cast<void**>(&ShowWindowAsync_Original));

    Wh_SetFunctionHook(
        reinterpret_cast<void*>(GetProcAddress(user32, "DefWindowProcW")),
        reinterpret_cast<void*>(DefWindowProcW_Hook),
        reinterpret_cast<void**>(&DefWindowProcW_Original));

    Wh_SetFunctionHook(
        reinterpret_cast<void*>(GetProcAddress(user32, "CloseWindow")),
        reinterpret_cast<void*>(CloseWindow_Hook),
        reinterpret_cast<void**>(&CloseWindow_Original));

    return TRUE;
}
