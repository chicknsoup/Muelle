//! Floating Start Menu popup anchored above (or beside) the Dock.
//!
//! Exists only while open: closing drops the HWND, DirectComposition visuals,
//! drawing surface, and session icon cache so idle RAM overhead stays zero.

use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicIsize, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
};

use anyhow::Result;
use muelle_core::frame::DockEdge;
use muelle_shell::{
    apps_catalog::{AppCatalogEntry, current_user_name},
    icons::{self, IconImage},
    power,
};
use windows::{
    Foundation::TimeSpan,
    UI::Composition::{
        CompositionSurfaceBrush, ContainerVisual, Desktop::DesktopWindowTarget, SpriteVisual,
    },
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::{
            Direct2D::{
                Common::{
                    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F,
                    D2D1_PIXEL_FORMAT,
                },
                D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_OPTIONS_NONE,
                D2D1_BITMAP_PROPERTIES1, D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_ELLIPSE,
                D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, D2D1_ROUNDED_RECT, ID2D1DeviceContext,
            },
            DirectWrite::{
                DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
                DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
                DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TRIMMING,
                DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
            },
            Dwm::{DWMWA_USE_HOSTBACKDROPBRUSH, DwmSetWindowAttribute},
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
        },
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
            LibraryLoader::GetModuleHandleW,
            Threading::{AttachThreadInput, GetCurrentThreadId},
            WinRT::Composition::ICompositorDesktopInterop,
        },
        UI::{
            Input::KeyboardAndMouse::{
                SetFocus, VK_BACK, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_TAB, VK_UP,
            },
            WindowsAndMessaging::{
                BringWindowToTop, CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos,
                GetForegroundWindow, GetWindowThreadProcessId, HWND_TOPMOST, IDC_ARROW, IDC_IBEAM,
                KillTimer, LoadCursorW, PostMessageW, RegisterClassW, SWP_SHOWWINDOW, SetCursor,
                SetForegroundWindow, SetTimer, SetWindowPos, WA_INACTIVE, WM_ACTIVATE, WM_APP,
                WM_CHAR, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL,
                WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
                WS_EX_TOPMOST, WS_POPUP,
            },
        },
    },
    core::{BOOL, Interface, h, w},
};
use windows_numerics::{Vector2, Vector3};

use crate::{app, appearance::Look, gfx::Gfx, menu::MenuItem, scene::Theme};

const WIDTH: f32 = 560.0;
const HEIGHT: f32 = 590.0;
const CORNER: f32 = 18.0;
const PAD: f32 = 18.0;
const SEARCH_TOP: f32 = 18.0;
const SEARCH_HEIGHT: f32 = 38.0;
const HEADER_TOP: f32 = 66.0;
const HEADER_HEIGHT: f32 = 28.0;
const CONTENT_TOP: f32 = 100.0;
const FOOTER_HEIGHT: f32 = 54.0;
const CONTENT_BOTTOM: f32 = HEIGHT - FOOTER_HEIGHT;
const GRID_COLS: usize = 6;
const GRID_CELL_H: f32 = 88.0;
const LIST_ROW_H: f32 = 40.0;
const DEFAULT_SEED_COUNT: usize = 18;
const DOCK_GAP: f32 = 14.0;
/// Extra transparent slide-in margin on the dock side so the card can slide
/// smoothly into place without clipping against the HWND edge.
const SLIDE_TRAVEL: f32 = 48.0;
const ICON_FETCH_PX: u32 = 96;
const ICON_QUEUE_CAPACITY: usize = 64;
const CARET_TIMER: usize = 1;
const CARET_BLINK_MS: u32 = 530;
const ICON_REPAINT_TIMER: usize = 2;
const ICON_REPAINT_DELAY_MS: u32 = 25;
const WM_ICONS_READY: u32 = WM_APP + 1;

const CMD_OPEN: u32 = 1;
const CMD_ADMIN: u32 = 2;
const CMD_REVEAL: u32 = 3;
const CMD_TOGGLE_PIN: u32 = 4;
const CMD_LOCK: u32 = 10;
const CMD_SLEEP: u32 = 11;
const CMD_SIGN_OUT: u32 = 12;
const CMD_RESTART: u32 = 13;
const CMD_SHUT_DOWN: u32 = 14;

/// Action emitted by the Start Menu popup back to `App`.
#[derive(Clone, Debug, PartialEq)]
pub enum StartMenuAction {
    Launch(String),
    LaunchAdmin(String),
    Reveal(String),
    TogglePin(String),
    OpenSettings,
    Lock,
    Sleep,
    SignOut,
    Restart,
    ShutDown,
    Close,
    ShowAppMenu {
        entry: AppCatalogEntry,
        cursor: POINT,
    },
    ShowPowerMenu {
        cursor: POINT,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ViewMode {
    Pinned,
    AllApps,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hit {
    Search,
    App(usize),
    ToggleMode,
    Settings,
    Power,
}

/// Floating Start Menu popup window.
pub struct StartMenu {
    hwnd: HWND,
    _target: DesktopWindowTarget,
    _root: ContainerVisual,
    content_visual: SpriteVisual,
    scale: f32,
    card_offset_dip: (f32, f32),
    look: Look,
    light: bool,
    width_px: u32,
    height_px: u32,
    user_name: String,
    catalog: Vec<AppCatalogEntry>,
    pinned: Vec<String>,
    win_pinned: Vec<String>,
    dock_pinned: Vec<String>,
    mode: ViewMode,
    query: String,
    caret_visible: bool,
    scroll: f32,
    selected: usize,
    hovered: Option<Hit>,
    icons: HashMap<String, Option<IconImage>>,
    pending_icons: HashSet<String>,
    icon_tx: SyncSender<(String, Option<String>)>,
    icon_rx: Receiver<(String, Option<IconImage>)>,
    icon_hwnd: Arc<AtomicIsize>,
    menu_open: bool,
}

impl StartMenu {
    #[expect(
        clippy::too_many_arguments,
        reason = "Window creation needs screen, dock, and theme geometry"
    )]
    pub fn open(
        gfx: &Gfx,
        look: Look,
        screen: RECT,
        work_area: RECT,
        dock_edge: DockEdge,
        dock_thickness_px: i32,
        scale: f32,
        catalog: Vec<AppCatalogEntry>,
        pinned: Vec<String>,
        win_pinned: Vec<String>,
        dock_pinned: Vec<String>,
    ) -> Result<Self> {
        let width_px = (WIDTH * scale).round().max(1.0) as i32;
        let height_px = (HEIGHT * scale).round().max(1.0) as i32;
        let slide_px = (SLIDE_TRAVEL * scale).round() as i32;
        let card_rect = popup_rect(
            screen,
            work_area,
            dock_edge,
            dock_thickness_px,
            width_px,
            height_px,
            (DOCK_GAP * scale).round() as i32,
        );
        // Expand the transparent HWND on the dock side so the slide-in animation
        // is never clipped by the window bounds.
        let (win_rect, card_offset_dip) = match dock_edge {
            DockEdge::Bottom => (
                RECT {
                    bottom: card_rect.bottom + slide_px,
                    ..card_rect
                },
                (0.0, 0.0),
            ),
            DockEdge::Left => (
                RECT {
                    left: card_rect.left - slide_px,
                    ..card_rect
                },
                (SLIDE_TRAVEL, 0.0),
            ),
            DockEdge::Right => (
                RECT {
                    right: card_rect.right + slide_px,
                    ..card_rect
                },
                (0.0, 0.0),
            ),
        };
        let win_w = win_rect.right - win_rect.left;
        let win_h = win_rect.bottom - win_rect.top;
        let hwnd = create_window(win_rect)?;
        // SAFETY: Valid owned window; enables DWM host backdrop for acrylic/glass.
        unsafe {
            let enable = BOOL::from(true);
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_HOSTBACKDROPBRUSH,
                (&raw const enable).cast(),
                std::mem::size_of::<BOOL>() as u32,
            );
        }

        let target = unsafe {
            gfx.compositor
                .cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(hwnd, true)?
        };
        let root = gfx.compositor.CreateContainerVisual()?;
        let size = Vector2 {
            X: width_px as f32,
            Y: height_px as f32,
        };
        root.SetSize(size)?;
        let clip = gfx.compositor.CreateRoundedRectangleGeometry()?;
        clip.SetSize(size)?;
        clip.SetCornerRadius(Vector2 {
            X: CORNER * scale,
            Y: CORNER * scale,
        })?;
        let geometric_clip = gfx.compositor.CreateGeometricClipWithGeometry(&clip)?;
        root.SetClip(&geometric_clip)?;

        // Glass / frosted backdrop layer matching SoupDock's Control Center and Calendar.
        let panel = Theme::for_controls(look).panel(gfx, size, CORNER * scale, scale)?;
        root.Children()?.InsertAtTop(&panel)?;

        let content_visual = gfx.compositor.CreateSpriteVisual()?;
        content_visual.SetSize(size)?;
        content_visual.SetOffset(Vector3 {
            X: 0.0,
            Y: 0.0,
            Z: 0.0,
        })?;
        root.Children()?.InsertAtTop(&content_visual)?;
        let rest_offset = Vector3 {
            X: (card_offset_dip.0 * scale).round(),
            Y: (card_offset_dip.1 * scale).round(),
            Z: 0.0,
        };
        root.SetOffset(rest_offset)?;
        target.SetRoot(&root)?;

        let (icon_tx, worker_rx) =
            mpsc::sync_channel::<(String, Option<String>)>(ICON_QUEUE_CAPACITY);
        let (worker_tx, icon_rx) = mpsc::channel::<(String, Option<IconImage>)>();
        let icon_hwnd = Arc::new(AtomicIsize::new(hwnd.0 as isize));
        let notify_hwnd = Arc::clone(&icon_hwnd);
        let _ = thread::Builder::new()
            .name("muelle-start-icons".into())
            .spawn(move || {
                power::set_thread_efficiency(true);
                // SAFETY: Worker owns its COM STA apartment for shell icon extraction.
                let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
                while let Ok((target, exe_path)) = worker_rx.recv() {
                    let loaded = com
                        .is_ok()
                        .then(|| {
                            icons::load_icon(&target, ICON_FETCH_PX).ok().or_else(|| {
                                exe_path
                                    .as_deref()
                                    .and_then(|p| icons::load_icon(p, ICON_FETCH_PX).ok())
                            })
                        })
                        .flatten();
                    if worker_tx.send((target, loaded)).is_err() {
                        break;
                    }
                    let target_hwnd = notify_hwnd.load(Ordering::Relaxed);
                    if target_hwnd != 0 {
                        // SAFETY: Payload-free notification; `Drop` clears `icon_hwnd`
                        // before destroying the popup HWND.
                        unsafe {
                            let _ = PostMessageW(
                                Some(HWND(target_hwnd as *mut _)),
                                WM_ICONS_READY,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                    }
                }
                if com.is_ok() {
                    // SAFETY: Balances successful initialization on this worker thread.
                    unsafe { CoUninitialize() };
                }
            });

        let mut this = Self {
            hwnd,
            _target: target,
            _root: root.clone(),
            content_visual,
            scale,
            card_offset_dip,
            look,
            light: look.light,
            width_px: width_px as u32,
            height_px: height_px as u32,
            user_name: current_user_name(),
            catalog,
            pinned,
            win_pinned,
            dock_pinned,
            mode: ViewMode::Pinned,
            query: String::new(),
            caret_visible: true,
            scroll: 0.0,
            selected: 0,
            hovered: None,
            icons: HashMap::new(),
            pending_icons: HashSet::new(),
            icon_tx,
            icon_rx,
            icon_hwnd,
            menu_open: false,
        };
        this.paint(gfx)?;

        // SAFETY: Show and focus our newly created Start Menu popup, then start
        // the GPU slide-up animation so 100% of the motion is visible from frame 0.
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                win_rect.left,
                win_rect.top,
                win_w,
                win_h,
                SWP_SHOWWINDOW,
            );
            force_foreground(hwnd);
            let _ = SetTimer(Some(hwnd), CARET_TIMER, CARET_BLINK_MS, None);
        }
        let _ = start_open_animation(gfx, &root, dock_edge, rest_offset, scale);
        Ok(this)
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn look(&self) -> Look {
        self.look
    }

    pub fn set_menu_open(&mut self, open: bool) {
        self.menu_open = open;
    }

    pub fn effective_pinned_aumids(&self) -> Vec<String> {
        pinned_entries(
            &self.catalog,
            &self.pinned,
            &self.win_pinned,
            &self.dock_pinned,
        )
        .into_iter()
        .map(|e| e.aumid.clone())
        .collect()
    }

    pub fn app_menu_items(&self, entry: &AppCatalogEntry) -> Vec<MenuItem> {
        let is_pinned = pinned_entries(
            &self.catalog,
            &self.pinned,
            &self.win_pinned,
            &self.dock_pinned,
        )
        .iter()
        .any(|e| e.aumid.eq_ignore_ascii_case(&entry.aumid));
        let mut items = vec![
            MenuItem::action(CMD_OPEN, "Open"),
            MenuItem::action(CMD_ADMIN, "Run as administrator"),
        ];
        if entry.exe_path.is_some() {
            items.push(MenuItem::action(CMD_REVEAL, "Open file location"));
        }
        items.push(MenuItem::Separator);
        items.push(MenuItem::action(
            CMD_TOGGLE_PIN,
            if is_pinned {
                "Unpin from Start"
            } else {
                "Pin to Start"
            },
        ));
        items
    }

    pub fn power_menu_items() -> Vec<MenuItem> {
        vec![
            MenuItem::action(CMD_LOCK, "Lock"),
            MenuItem::action(CMD_SLEEP, "Sleep"),
            MenuItem::action(CMD_SIGN_OUT, "Sign out"),
            MenuItem::Separator,
            MenuItem::action(CMD_RESTART, "Restart"),
            MenuItem::action(CMD_SHUT_DOWN, "Shut down"),
        ]
    }

    pub fn resolve_app_menu_choice(
        entry: &AppCatalogEntry,
        choice: Option<u32>,
    ) -> Option<StartMenuAction> {
        match choice {
            Some(CMD_OPEN) => Some(StartMenuAction::Launch(entry.target.clone())),
            Some(CMD_ADMIN) => Some(StartMenuAction::LaunchAdmin(entry.target.clone())),
            Some(CMD_REVEAL) => entry.exe_path.clone().map(StartMenuAction::Reveal),
            Some(CMD_TOGGLE_PIN) => Some(StartMenuAction::TogglePin(entry.aumid.clone())),
            _ => None,
        }
    }

    pub fn resolve_power_menu_choice(choice: Option<u32>) -> Option<StartMenuAction> {
        match choice {
            Some(CMD_LOCK) => Some(StartMenuAction::Lock),
            Some(CMD_SLEEP) => Some(StartMenuAction::Sleep),
            Some(CMD_SIGN_OUT) => Some(StartMenuAction::SignOut),
            Some(CMD_RESTART) => Some(StartMenuAction::Restart),
            Some(CMD_SHUT_DOWN) => Some(StartMenuAction::ShutDown),
            _ => None,
        }
    }

    pub fn set_catalog(
        &mut self,
        gfx: &Gfx,
        catalog: Vec<AppCatalogEntry>,
        win_pinned: Vec<String>,
    ) -> Result<()> {
        self.catalog = catalog;
        self.win_pinned = win_pinned;
        self.clamp_state();
        self.paint(gfx)
    }

    pub fn set_pinned(&mut self, gfx: &Gfx, pinned: Vec<String>) -> Result<()> {
        self.pinned = pinned;
        self.clamp_state();
        self.paint(gfx)
    }

    fn visible_entries(&self) -> Vec<&AppCatalogEntry> {
        if !self.query.trim().is_empty() {
            return filter_entries(&self.catalog, &self.query);
        }
        match self.mode {
            ViewMode::Pinned => pinned_entries(
                &self.catalog,
                &self.pinned,
                &self.win_pinned,
                &self.dock_pinned,
            ),
            ViewMode::AllApps => self.catalog.iter().collect(),
        }
    }

    fn is_grid_view(&self) -> bool {
        self.query.trim().is_empty() && self.mode == ViewMode::Pinned
    }

    fn max_scroll(&self, count: usize) -> f32 {
        let viewport = CONTENT_BOTTOM - CONTENT_TOP;
        let total = if self.is_grid_view() {
            let rows = count.div_ceil(GRID_COLS);
            rows as f32 * GRID_CELL_H
        } else {
            count as f32 * LIST_ROW_H
        };
        (total - viewport).max(0.0)
    }

    fn clamp_state(&mut self) {
        let count = self.visible_entries().len();
        if count == 0 {
            self.selected = 0;
        } else if self.selected >= count {
            self.selected = count - 1;
        }
        let max_s = self.max_scroll(count);
        self.scroll = self.scroll.clamp(0.0, max_s);
    }

    fn ensure_selected_visible(&mut self) {
        let viewport = CONTENT_BOTTOM - CONTENT_TOP;
        let (top, bottom) = if self.is_grid_view() {
            let row = self.selected / GRID_COLS;
            (row as f32 * GRID_CELL_H, (row + 1) as f32 * GRID_CELL_H)
        } else {
            (
                self.selected as f32 * LIST_ROW_H,
                (self.selected + 1) as f32 * LIST_ROW_H,
            )
        };
        if top < self.scroll {
            self.scroll = top;
        } else if bottom > self.scroll + viewport {
            self.scroll = (bottom - viewport).max(0.0);
        }
    }

    fn hit_test(&self, raw_x_dip: f32, raw_y_dip: f32) -> Option<Hit> {
        let x_dip = raw_x_dip - self.card_offset_dip.0;
        let y_dip = raw_y_dip - self.card_offset_dip.1;
        if !(0.0..=WIDTH).contains(&x_dip) || !(0.0..=HEIGHT).contains(&y_dip) {
            return None;
        }
        if (SEARCH_TOP..=SEARCH_TOP + SEARCH_HEIGHT).contains(&y_dip)
            && (PAD..=WIDTH - PAD).contains(&x_dip)
        {
            return Some(Hit::Search);
        }
        // Mode toggle pill at top-right of header (only when not searching)
        if self.query.trim().is_empty()
            && (HEADER_TOP..=HEADER_TOP + HEADER_HEIGHT).contains(&y_dip)
            && (WIDTH - PAD - 92.0..=WIDTH - PAD).contains(&x_dip)
        {
            return Some(Hit::ToggleMode);
        }
        // Footer buttons
        if y_dip >= CONTENT_BOTTOM {
            let power_left = WIDTH - PAD - 36.0;
            let settings_left = power_left - 40.0;
            if x_dip >= power_left && x_dip <= WIDTH - PAD {
                return Some(Hit::Power);
            }
            if x_dip >= settings_left && x_dip < power_left - 4.0 {
                return Some(Hit::Settings);
            }
            return None;
        }
        // Content area
        if y_dip < CONTENT_TOP || x_dip < PAD || x_dip > WIDTH - PAD {
            return None;
        }
        let entries = self.visible_entries();
        let rel_y = y_dip - CONTENT_TOP + self.scroll;
        if self.is_grid_view() {
            let col_w = (WIDTH - 2.0 * PAD) / GRID_COLS as f32;
            let col = ((x_dip - PAD) / col_w) as usize;
            let row = (rel_y / GRID_CELL_H) as usize;
            let idx = row * GRID_COLS + col.min(GRID_COLS - 1);
            (idx < entries.len()).then_some(Hit::App(idx))
        } else {
            let idx = (rel_y / LIST_ROW_H) as usize;
            (idx < entries.len()).then_some(Hit::App(idx))
        }
    }

    fn drain_loaded_icons(&mut self) -> bool {
        let mut received = false;
        for (target, loaded) in self.icon_rx.try_iter() {
            self.pending_icons.remove(&target);
            self.icons.insert(target, loaded);
            received = true;
        }
        received
    }

    fn queue_visible_icons(&mut self) {
        let is_grid = self.is_grid_view();
        let scroll = self.scroll;
        let viewport = CONTENT_BOTTOM - CONTENT_TOP;
        let targets: Vec<(String, Option<String>)> = self
            .visible_entries()
            .into_iter()
            .enumerate()
            .filter(|(i, _)| {
                let (top, bot) = if is_grid {
                    let r = i / GRID_COLS;
                    (r as f32 * GRID_CELL_H, (r + 1) as f32 * GRID_CELL_H)
                } else {
                    (*i as f32 * LIST_ROW_H, (*i + 1) as f32 * LIST_ROW_H)
                };
                bot >= scroll && top <= scroll + viewport
            })
            .filter(|(_, e)| {
                !self.icons.contains_key(&e.target) && !self.pending_icons.contains(&e.target)
            })
            .map(|(_, e)| (e.target.clone(), e.exe_path.clone()))
            .collect();

        for (target, exe_path) in targets {
            if self.icon_tx.try_send((target.clone(), exe_path)).is_ok() {
                self.pending_icons.insert(target);
            }
        }
    }

    fn paint(&mut self, gfx: &Gfx) -> Result<()> {
        self.drain_loaded_icons();
        self.queue_visible_icons();
        let s = self.scale;
        let light = self.light;
        let is_grid = self.is_grid_view();
        let query = self.query.clone();
        let caret_visible = self.caret_visible;
        let mode = self.mode;
        let scroll = self.scroll;
        let selected = self.selected;
        let hovered = self.hovered;
        let user_name = self.user_name.clone();
        let entries: Vec<AppCatalogEntry> = self.visible_entries().into_iter().cloned().collect();
        let max_scroll = self.max_scroll(entries.len());
        let icons = &self.icons;

        let brush: CompositionSurfaceBrush =
            gfx.draw_custom(self.width_px, self.height_px, |dc, dwrite| {
                let ink = if light {
                    D2D1_COLOR_F {
                        r: 0.08,
                        g: 0.09,
                        b: 0.12,
                        a: 1.0,
                    }
                } else {
                    D2D1_COLOR_F {
                        r: 0.96,
                        g: 0.97,
                        b: 0.99,
                        a: 1.0,
                    }
                };
                let muted = D2D1_COLOR_F { a: 0.58, ..ink };
                let surface_fill = if light {
                    D2D1_COLOR_F {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: 0.06,
                    }
                } else {
                    D2D1_COLOR_F {
                        r: 1.0,
                        g: 1.0,
                        b: 1.0,
                        a: 0.08,
                    }
                };
                let hover_fill = if light {
                    D2D1_COLOR_F {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: 0.09,
                    }
                } else {
                    D2D1_COLOR_F {
                        r: 1.0,
                        g: 1.0,
                        b: 1.0,
                        a: 0.13,
                    }
                };
                let select_fill = if light {
                    D2D1_COLOR_F {
                        r: 0.0,
                        g: 0.45,
                        b: 0.95,
                        a: 0.14,
                    }
                } else {
                    D2D1_COLOR_F {
                        r: 0.35,
                        g: 0.68,
                        b: 1.0,
                        a: 0.22,
                    }
                };
                let border_color = if light {
                    D2D1_COLOR_F {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: 0.12,
                    }
                } else {
                    D2D1_COLOR_F {
                        r: 1.0,
                        g: 1.0,
                        b: 1.0,
                        a: 0.15,
                    }
                };

                // SAFETY: All D2D/DWrite objects remain alive for the duration of the draw calls.
                unsafe {
                    let ink_brush = dc.CreateSolidColorBrush(&ink, None)?;
                    let muted_brush = dc.CreateSolidColorBrush(&muted, None)?;
                    let surface_brush = dc.CreateSolidColorBrush(&surface_fill, None)?;
                    let hover_brush = dc.CreateSolidColorBrush(&hover_fill, None)?;
                    let select_brush = dc.CreateSolidColorBrush(&select_fill, None)?;
                    let border_brush = dc.CreateSolidColorBrush(&border_color, None)?;

                    // Outer glass rim
                    dc.DrawRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect: D2D_RECT_F {
                                left: 0.5 * s,
                                top: 0.5 * s,
                                right: (WIDTH - 0.5) * s,
                                bottom: (HEIGHT - 0.5) * s,
                            },
                            radiusX: CORNER * s,
                            radiusY: CORNER * s,
                        },
                        &border_brush,
                        1.0 * s,
                        None,
                    );

                    // 1. Search bar
                    let search_rect = D2D_RECT_F {
                        left: PAD * s,
                        top: SEARCH_TOP * s,
                        right: (WIDTH - PAD) * s,
                        bottom: (SEARCH_TOP + SEARCH_HEIGHT) * s,
                    };
                    dc.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect: search_rect,
                            radiusX: 10.0 * s,
                            radiusY: 10.0 * s,
                        },
                        &surface_brush,
                    );
                    let focus_border = dc.CreateSolidColorBrush(
                        &if light {
                            D2D1_COLOR_F {
                                r: 0.0,
                                g: 0.45,
                                b: 0.95,
                                a: 0.55,
                            }
                        } else {
                            D2D1_COLOR_F {
                                r: 0.40,
                                g: 0.72,
                                b: 1.0,
                                a: 0.60,
                            }
                        },
                        None,
                    )?;
                    dc.DrawRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect: search_rect,
                            radiusX: 10.0 * s,
                            radiusY: 10.0 * s,
                        },
                        &focus_border,
                        1.25 * s,
                        None,
                    );

                    let glyph_fmt = dwrite.CreateTextFormat(
                        w!("Segoe Fluent Icons"),
                        None,
                        DWRITE_FONT_WEIGHT_NORMAL,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        14.0 * s,
                        w!(""),
                    )?;
                    glyph_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
                    glyph_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;

                    let search_icon: [u16; 1] = [0xE721];
                    dc.DrawText(
                        &search_icon,
                        &glyph_fmt,
                        &D2D_RECT_F {
                            left: (PAD + 8.0) * s,
                            top: SEARCH_TOP * s,
                            right: (PAD + 34.0) * s,
                            bottom: (SEARCH_TOP + SEARCH_HEIGHT) * s,
                        },
                        &muted_brush,
                        D2D1_DRAW_TEXT_OPTIONS_NONE,
                        windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                    );

                    let search_fmt = dwrite.CreateTextFormat(
                        w!("Segoe UI Variable Text"),
                        None,
                        DWRITE_FONT_WEIGHT_NORMAL,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        14.0 * s,
                        w!(""),
                    )?;
                    search_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                    search_fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;

                    let text_left = (PAD + 38.0) * s;
                    let text_max_w = ((WIDTH - PAD - 12.0) - (PAD + 38.0)).max(1.0) * s;
                    let caret_x = if query.is_empty() {
                        let placeholder: Vec<u16> = "Type to search apps…".encode_utf16().collect();
                        dc.DrawText(
                            &placeholder,
                            &search_fmt,
                            &D2D_RECT_F {
                                left: text_left,
                                top: SEARCH_TOP * s,
                                right: (WIDTH - PAD - 12.0) * s,
                                bottom: (SEARCH_TOP + SEARCH_HEIGHT) * s,
                            },
                            &muted_brush,
                            D2D1_DRAW_TEXT_OPTIONS_NONE,
                            windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                        );
                        text_left
                    } else {
                        let q_utf16: Vec<u16> = query.encode_utf16().collect();
                        let layout = dwrite.CreateTextLayout(
                            &q_utf16,
                            &search_fmt,
                            text_max_w,
                            SEARCH_HEIGHT * s,
                        )?;
                        let mut metrics = std::mem::zeroed();
                        layout.GetMetrics(&mut metrics)?;
                        dc.DrawTextLayout(
                            Vector2 {
                                X: text_left,
                                Y: SEARCH_TOP * s,
                            },
                            &layout,
                            &ink_brush,
                            D2D1_DRAW_TEXT_OPTIONS_NONE,
                        );
                        (text_left + metrics.widthIncludingTrailingWhitespace)
                            .min((WIDTH - PAD - 14.0) * s)
                    };
                    if caret_visible {
                        let cx = caret_x.round() + 0.5;
                        dc.DrawLine(
                            Vector2 {
                                X: cx,
                                Y: (SEARCH_TOP + 9.0) * s,
                            },
                            Vector2 {
                                X: cx,
                                Y: (SEARCH_TOP + SEARCH_HEIGHT - 9.0) * s,
                            },
                            &ink_brush,
                            1.5 * s,
                            None,
                        );
                    }

                    // 2. Section header + Mode toggle button
                    let header_fmt = dwrite.CreateTextFormat(
                        w!("Segoe UI Variable Text"),
                        None,
                        DWRITE_FONT_WEIGHT_SEMI_BOLD,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        13.0 * s,
                        w!(""),
                    )?;
                    header_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                    let heading = if !query.trim().is_empty() {
                        format!("Results ({})", entries.len())
                    } else if mode == ViewMode::Pinned {
                        "Pinned".to_owned()
                    } else {
                        format!("All apps ({})", entries.len())
                    };
                    let h_utf16: Vec<u16> = heading.encode_utf16().collect();
                    dc.DrawText(
                        &h_utf16,
                        &header_fmt,
                        &D2D_RECT_F {
                            left: (PAD + 4.0) * s,
                            top: HEADER_TOP * s,
                            right: (WIDTH - PAD - 100.0) * s,
                            bottom: (HEADER_TOP + HEADER_HEIGHT) * s,
                        },
                        &ink_brush,
                        D2D1_DRAW_TEXT_OPTIONS_NONE,
                        windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                    );

                    if query.trim().is_empty() {
                        let btn_rect = D2D_RECT_F {
                            left: (WIDTH - PAD - 88.0) * s,
                            top: (HEADER_TOP + 2.0) * s,
                            right: (WIDTH - PAD) * s,
                            bottom: (HEADER_TOP + HEADER_HEIGHT - 2.0) * s,
                        };
                        let btn_fill = if hovered == Some(Hit::ToggleMode) {
                            &hover_brush
                        } else {
                            &surface_brush
                        };
                        dc.FillRoundedRectangle(
                            &D2D1_ROUNDED_RECT {
                                rect: btn_rect,
                                radiusX: 6.0 * s,
                                radiusY: 6.0 * s,
                            },
                            btn_fill,
                        );
                        let btn_fmt = dwrite.CreateTextFormat(
                            w!("Segoe UI Variable Text"),
                            None,
                            DWRITE_FONT_WEIGHT_MEDIUM,
                            DWRITE_FONT_STYLE_NORMAL,
                            DWRITE_FONT_STRETCH_NORMAL,
                            12.0 * s,
                            w!(""),
                        )?;
                        btn_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
                        btn_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                        let label = if mode == ViewMode::Pinned {
                            "All apps ›"
                        } else {
                            "‹ Pinned"
                        };
                        let l_utf16: Vec<u16> = label.encode_utf16().collect();
                        dc.DrawText(
                            &l_utf16,
                            &btn_fmt,
                            &btn_rect,
                            &ink_brush,
                            D2D1_DRAW_TEXT_OPTIONS_NONE,
                            windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                        );
                    }

                    // 3. Content area (clipped)
                    let clip_rect = D2D_RECT_F {
                        left: PAD * s,
                        top: CONTENT_TOP * s,
                        right: (WIDTH - PAD) * s,
                        bottom: CONTENT_BOTTOM * s,
                    };
                    dc.PushAxisAlignedClip(&clip_rect, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);

                    let label_fmt = dwrite.CreateTextFormat(
                        w!("Segoe UI Variable Text"),
                        None,
                        DWRITE_FONT_WEIGHT_NORMAL,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        (if is_grid { 11.5 } else { 13.0 }) * s,
                        w!(""),
                    )?;
                    label_fmt.SetTextAlignment(if is_grid {
                        DWRITE_TEXT_ALIGNMENT_CENTER
                    } else {
                        DWRITE_TEXT_ALIGNMENT_LEADING
                    })?;
                    label_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                    label_fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                    let ellipsis = dwrite.CreateEllipsisTrimmingSign(&label_fmt)?;
                    label_fmt.SetTrimming(
                        &DWRITE_TRIMMING {
                            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                            delimiter: 0,
                            delimiterCount: 0,
                        },
                        &ellipsis,
                    )?;

                    let bitmap_props = D2D1_BITMAP_PROPERTIES1 {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                        },
                        dpiX: 96.0,
                        dpiY: 96.0,
                        bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                        ..Default::default()
                    };

                    if entries.is_empty() {
                        let empty_msg = if self.catalog.is_empty() {
                            "Loading apps…"
                        } else {
                            "No matching apps"
                        };
                        let e_utf16: Vec<u16> = empty_msg.encode_utf16().collect();
                        dc.DrawText(
                            &e_utf16,
                            &search_fmt,
                            &D2D_RECT_F {
                                left: (PAD + 8.0) * s,
                                top: (CONTENT_TOP + 20.0) * s,
                                right: (WIDTH - PAD) * s,
                                bottom: (CONTENT_TOP + 60.0) * s,
                            },
                            &muted_brush,
                            D2D1_DRAW_TEXT_OPTIONS_NONE,
                            windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                        );
                    } else if is_grid {
                        let col_w = (WIDTH - 2.0 * PAD) / GRID_COLS as f32;
                        for (idx, entry) in entries.iter().enumerate() {
                            let row = idx / GRID_COLS;
                            let col = idx % GRID_COLS;
                            let y = CONTENT_TOP + row as f32 * GRID_CELL_H - scroll;
                            if y + GRID_CELL_H < CONTENT_TOP || y > CONTENT_BOTTOM {
                                continue;
                            }
                            let x = PAD + col as f32 * col_w;
                            let cell = D2D_RECT_F {
                                left: (x + 3.0) * s,
                                top: (y + 3.0) * s,
                                right: (x + col_w - 3.0) * s,
                                bottom: (y + GRID_CELL_H - 3.0) * s,
                            };
                            if idx == selected {
                                dc.FillRoundedRectangle(
                                    &D2D1_ROUNDED_RECT {
                                        rect: cell,
                                        radiusX: 10.0 * s,
                                        radiusY: 10.0 * s,
                                    },
                                    &select_brush,
                                );
                            } else if hovered == Some(Hit::App(idx)) {
                                dc.FillRoundedRectangle(
                                    &D2D1_ROUNDED_RECT {
                                        rect: cell,
                                        radiusX: 10.0 * s,
                                        radiusY: 10.0 * s,
                                    },
                                    &hover_brush,
                                );
                            }
                            let icon_px = (36.0 * s).round();
                            let icon_left = ((x + (col_w - 36.0) / 2.0) * s).round();
                            let icon_top = ((y + 12.0) * s).round();
                            let icon_rect = D2D_RECT_F {
                                left: icon_left,
                                top: icon_top,
                                right: icon_left + icon_px,
                                bottom: icon_top + icon_px,
                            };
                            draw_app_icon(
                                dc,
                                icons.get(&entry.target).and_then(Option::as_ref),
                                icon_rect,
                                &bitmap_props,
                                &surface_brush,
                                s,
                            );
                            let name_utf16: Vec<u16> = entry.name.encode_utf16().collect();
                            dc.DrawText(
                                &name_utf16,
                                &label_fmt,
                                &D2D_RECT_F {
                                    left: (x + 5.0) * s,
                                    top: (y + 52.0) * s,
                                    right: (x + col_w - 5.0) * s,
                                    bottom: (y + GRID_CELL_H - 6.0) * s,
                                },
                                &ink_brush,
                                D2D1_DRAW_TEXT_OPTIONS_NONE,
                                windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                            );
                        }
                    } else {
                        for (idx, entry) in entries.iter().enumerate() {
                            let y = CONTENT_TOP + idx as f32 * LIST_ROW_H - scroll;
                            if y + LIST_ROW_H < CONTENT_TOP || y > CONTENT_BOTTOM {
                                continue;
                            }
                            let row_rect = D2D_RECT_F {
                                left: PAD * s,
                                top: (y + 2.0) * s,
                                right: (WIDTH - PAD - 8.0) * s,
                                bottom: (y + LIST_ROW_H - 2.0) * s,
                            };
                            if idx == selected {
                                dc.FillRoundedRectangle(
                                    &D2D1_ROUNDED_RECT {
                                        rect: row_rect,
                                        radiusX: 8.0 * s,
                                        radiusY: 8.0 * s,
                                    },
                                    &select_brush,
                                );
                            } else if hovered == Some(Hit::App(idx)) {
                                dc.FillRoundedRectangle(
                                    &D2D1_ROUNDED_RECT {
                                        rect: row_rect,
                                        radiusX: 8.0 * s,
                                        radiusY: 8.0 * s,
                                    },
                                    &hover_brush,
                                );
                            }
                            let icon_px = (24.0 * s).round();
                            let icon_left = ((PAD + 10.0) * s).round();
                            let icon_top = ((y + (LIST_ROW_H - 24.0) / 2.0) * s).round();
                            let icon_rect = D2D_RECT_F {
                                left: icon_left,
                                top: icon_top,
                                right: icon_left + icon_px,
                                bottom: icon_top + icon_px,
                            };
                            draw_app_icon(
                                dc,
                                icons.get(&entry.target).and_then(Option::as_ref),
                                icon_rect,
                                &bitmap_props,
                                &surface_brush,
                                s,
                            );
                            let name_utf16: Vec<u16> = entry.name.encode_utf16().collect();
                            dc.DrawText(
                                &name_utf16,
                                &label_fmt,
                                &D2D_RECT_F {
                                    left: (PAD + 44.0) * s,
                                    top: y * s,
                                    right: (WIDTH - PAD - 16.0) * s,
                                    bottom: (y + LIST_ROW_H) * s,
                                },
                                &ink_brush,
                                D2D1_DRAW_TEXT_OPTIONS_NONE,
                                windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                            );
                        }
                    }

                    // Thin scrollbar indicator when scrollable
                    if max_scroll > 0.0 {
                        let viewport = CONTENT_BOTTOM - CONTENT_TOP;
                        let thumb_h = (viewport * viewport / (viewport + max_scroll)).clamp(28.0, viewport);
                        let thumb_y = CONTENT_TOP + (scroll / max_scroll) * (viewport - thumb_h);
                        dc.FillRoundedRectangle(
                            &D2D1_ROUNDED_RECT {
                                rect: D2D_RECT_F {
                                    left: (WIDTH - PAD - 4.0) * s,
                                    top: thumb_y * s,
                                    right: (WIDTH - PAD) * s,
                                    bottom: (thumb_y + thumb_h) * s,
                                },
                                radiusX: 2.0 * s,
                                radiusY: 2.0 * s,
                            },
                            &border_brush,
                        );
                    }
                    dc.PopAxisAlignedClip();

                    // 4. Footer divider + User badge + Settings & Power buttons
                    dc.DrawLine(
                        Vector2 {
                            X: PAD * s,
                            Y: CONTENT_BOTTOM * s,
                        },
                        Vector2 {
                            X: (WIDTH - PAD) * s,
                            Y: CONTENT_BOTTOM * s,
                        },
                        &border_brush,
                        1.0 * s,
                        None,
                    );

                    let avatar_cy = CONTENT_BOTTOM + FOOTER_HEIGHT / 2.0;
                    let avatar_cx = PAD + 16.0;
                    dc.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: Vector2 {
                                X: avatar_cx * s,
                                Y: avatar_cy * s,
                            },
                            radiusX: 13.0 * s,
                            radiusY: 13.0 * s,
                        },
                        &select_brush,
                    );
                    let initial = user_name
                        .chars()
                        .next()
                        .unwrap_or('U')
                        .to_uppercase()
                        .to_string();
                    let init_fmt = dwrite.CreateTextFormat(
                        w!("Segoe UI Variable Text"),
                        None,
                        DWRITE_FONT_WEIGHT_BOLD,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        12.0 * s,
                        w!(""),
                    )?;
                    init_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
                    init_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                    let init_u16: Vec<u16> = initial.encode_utf16().collect();
                    dc.DrawText(
                        &init_u16,
                        &init_fmt,
                        &D2D_RECT_F {
                            left: (avatar_cx - 13.0) * s,
                            top: (avatar_cy - 13.0) * s,
                            right: (avatar_cx + 13.0) * s,
                            bottom: (avatar_cy + 13.0) * s,
                        },
                        &ink_brush,
                        D2D1_DRAW_TEXT_OPTIONS_NONE,
                        windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                    );

                    let user_u16: Vec<u16> = user_name.encode_utf16().collect();
                    dc.DrawText(
                        &user_u16,
                        &header_fmt,
                        &D2D_RECT_F {
                            left: (PAD + 38.0) * s,
                            top: CONTENT_BOTTOM * s,
                            right: (WIDTH - PAD - 90.0) * s,
                            bottom: HEIGHT * s,
                        },
                        &ink_brush,
                        D2D1_DRAW_TEXT_OPTIONS_NONE,
                        windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                    );

                    let power_left = WIDTH - PAD - 36.0;
                    let settings_left = power_left - 40.0;
                    for (hit, left, glyph) in [
                        (Hit::Settings, settings_left, 0xE713u16),
                        (Hit::Power, power_left, 0xE7E8u16),
                    ] {
                        let btn = D2D_RECT_F {
                            left: left * s,
                            top: (CONTENT_BOTTOM + 9.0) * s,
                            right: (left + 36.0) * s,
                            bottom: (HEIGHT - 9.0) * s,
                        };
                        if hovered == Some(hit) {
                            dc.FillRoundedRectangle(
                                &D2D1_ROUNDED_RECT {
                                    rect: btn,
                                    radiusX: 8.0 * s,
                                    radiusY: 8.0 * s,
                                },
                                &hover_brush,
                            );
                        }
                        let g: [u16; 1] = [glyph];
                        dc.DrawText(
                            &g,
                            &glyph_fmt,
                            &btn,
                            &ink_brush,
                            D2D1_DRAW_TEXT_OPTIONS_NONE,
                            windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                        );
                    }
                }
                Ok(())
            })?;

        self.content_visual.SetBrush(&brush)?;
        Ok(())
    }

    pub fn handle_message(
        &mut self,
        gfx: &Gfx,
        msg: u32,
        w: WPARAM,
        l: LPARAM,
    ) -> Result<Option<StartMenuAction>> {
        match msg {
            WM_ACTIVATE => {
                let state = (w.0 & 0xFFFF) as u32;
                if state == WA_INACTIVE && !self.menu_open {
                    return Ok(Some(StartMenuAction::Close));
                }
            }
            WM_ICONS_READY => {
                if self.drain_loaded_icons() {
                    // SAFETY: Coalesce rapid icon completions into a single repaint.
                    unsafe {
                        let _ = SetTimer(
                            Some(self.hwnd),
                            ICON_REPAINT_TIMER,
                            ICON_REPAINT_DELAY_MS,
                            None,
                        );
                    }
                }
            }
            WM_TIMER if w.0 == ICON_REPAINT_TIMER => {
                // SAFETY: Owned one-shot coalesce timer on this popup HWND.
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), ICON_REPAINT_TIMER);
                }
                self.paint(gfx)?;
            }
            WM_TIMER if w.0 == CARET_TIMER => {
                self.caret_visible = !self.caret_visible;
                self.paint(gfx)?;
            }
            WM_MOUSEMOVE => {
                let x = (l.0 & 0xFFFF) as i16 as f32 / self.scale;
                let y = ((l.0 >> 16) & 0xFFFF) as i16 as f32 / self.scale;
                let hit = self.hit_test(x, y);
                // SAFETY: Standard Win32 cursor update on mouse move.
                unsafe {
                    let cursor_id = if hit == Some(Hit::Search) {
                        IDC_IBEAM
                    } else {
                        IDC_ARROW
                    };
                    if let Ok(cur) = LoadCursorW(None, cursor_id) {
                        let _ = SetCursor(Some(cur));
                    }
                }
                if hit != self.hovered {
                    self.hovered = hit;
                    self.paint(gfx)?;
                }
            }
            WM_MOUSEWHEEL => {
                let delta = ((w.0 >> 16) as i16) as f32;
                let count = self.visible_entries().len();
                let max_s = self.max_scroll(count);
                let next = (self.scroll - delta * 0.45).clamp(0.0, max_s);
                if (next - self.scroll).abs() > 0.5 {
                    self.scroll = next;
                    self.paint(gfx)?;
                }
            }
            WM_LBUTTONDOWN => {
                // SAFETY: Clicking inside our popup ensures keyboard focus for search typing.
                unsafe {
                    let _ = SetFocus(Some(self.hwnd));
                }
                if !self.caret_visible {
                    self.caret_visible = true;
                    self.paint(gfx)?;
                }
            }
            WM_LBUTTONUP => {
                let x = (l.0 & 0xFFFF) as i16 as f32 / self.scale;
                let y = ((l.0 >> 16) & 0xFFFF) as i16 as f32 / self.scale;
                match self.hit_test(x, y) {
                    Some(Hit::Search) => {
                        self.caret_visible = true;
                        self.paint(gfx)?;
                    }
                    Some(Hit::ToggleMode) => {
                        self.mode = match self.mode {
                            ViewMode::Pinned => ViewMode::AllApps,
                            ViewMode::AllApps => ViewMode::Pinned,
                        };
                        self.scroll = 0.0;
                        self.selected = 0;
                        self.paint(gfx)?;
                    }
                    Some(Hit::Settings) => return Ok(Some(StartMenuAction::OpenSettings)),
                    Some(Hit::Power) => {
                        let mut cursor = POINT::default();
                        // SAFETY: Read-only pointer query.
                        unsafe {
                            let _ = GetCursorPos(&mut cursor);
                        }
                        self.menu_open = true;
                        return Ok(Some(StartMenuAction::ShowPowerMenu { cursor }));
                    }
                    Some(Hit::App(idx)) => {
                        if let Some(entry) = self.visible_entries().get(idx) {
                            return Ok(Some(StartMenuAction::Launch(entry.target.clone())));
                        }
                    }
                    None => {}
                }
            }
            WM_RBUTTONUP => {
                let x = (l.0 & 0xFFFF) as i16 as f32 / self.scale;
                let y = ((l.0 >> 16) & 0xFFFF) as i16 as f32 / self.scale;
                if let Some(Hit::App(idx)) = self.hit_test(x, y)
                    && let Some(entry) = self.visible_entries().get(idx).map(|e| (*e).clone())
                {
                    let mut cursor = POINT::default();
                    // SAFETY: Read-only pointer query.
                    unsafe {
                        let _ = GetCursorPos(&mut cursor);
                    }
                    self.menu_open = true;
                    return Ok(Some(StartMenuAction::ShowAppMenu { entry, cursor }));
                }
            }
            WM_KEYDOWN => {
                let vk = w.0 as u16;
                let count = self.visible_entries().len();
                if vk == VK_ESCAPE.0 {
                    if !self.query.is_empty() {
                        self.query.clear();
                        self.scroll = 0.0;
                        self.selected = 0;
                        self.paint(gfx)?;
                    } else {
                        return Ok(Some(StartMenuAction::Close));
                    }
                } else if vk == VK_RETURN.0 {
                    if let Some(entry) = self.visible_entries().get(self.selected) {
                        return Ok(Some(StartMenuAction::Launch(entry.target.clone())));
                    }
                } else if vk == VK_BACK.0 {
                    if self.query.pop().is_some() {
                        self.caret_visible = true;
                        self.scroll = 0.0;
                        self.selected = 0;
                        self.paint(gfx)?;
                    }
                } else if vk == VK_TAB.0 && self.query.trim().is_empty() {
                    self.mode = match self.mode {
                        ViewMode::Pinned => ViewMode::AllApps,
                        ViewMode::AllApps => ViewMode::Pinned,
                    };
                    self.scroll = 0.0;
                    self.selected = 0;
                    self.paint(gfx)?;
                } else if count > 0 {
                    let step = if self.is_grid_view() { GRID_COLS } else { 1 };
                    let next = if vk == VK_RIGHT.0 {
                        (self.selected + 1).min(count - 1)
                    } else if vk == VK_LEFT.0 {
                        self.selected.saturating_sub(1)
                    } else if vk == VK_DOWN.0 {
                        (self.selected + step).min(count - 1)
                    } else if vk == VK_UP.0 {
                        self.selected.saturating_sub(step)
                    } else {
                        self.selected
                    };
                    if next != self.selected {
                        self.selected = next;
                        self.ensure_selected_visible();
                        self.paint(gfx)?;
                    }
                }
            }
            WM_CHAR => {
                if let Some(ch) = char::from_u32(w.0 as u32)
                    && !ch.is_control()
                {
                    self.query.push(ch);
                    self.caret_visible = true;
                    self.scroll = 0.0;
                    self.selected = 0;
                    self.paint(gfx)?;
                }
            }
            _ => {}
        }
        Ok(None)
    }
}

impl Drop for StartMenu {
    fn drop(&mut self) {
        self.icon_hwnd.store(0, Ordering::Relaxed);
        // SAFETY: Owned popup HWND and timers created in `StartMenu::open`.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), CARET_TIMER);
            let _ = KillTimer(Some(self.hwnd), ICON_REPAINT_TIMER);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

unsafe fn draw_app_icon(
    dc: &ID2D1DeviceContext,
    icon: Option<&IconImage>,
    dest: D2D_RECT_F,
    props: &D2D1_BITMAP_PROPERTIES1,
    fallback_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
    scale: f32,
) {
    if let Some(img) = icon
        && img.width > 0
        && img.height > 0
        && img.bgra.len() == (img.width * img.height * 4) as usize
        && let Ok(bitmap) = unsafe {
            dc.CreateBitmap(
                D2D_SIZE_U {
                    width: img.width,
                    height: img.height,
                },
                Some(img.bgra.as_ptr().cast()),
                img.width * 4,
                props,
            )
        }
    {
        unsafe {
            dc.DrawBitmap(
                &bitmap,
                Some(&dest),
                1.0,
                D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                None,
                None,
            );
        }
        return;
    }
    unsafe {
        dc.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: dest,
                radiusX: 8.0 * scale,
                radiusY: 8.0 * scale,
            },
            fallback_brush,
        );
    }
}

fn create_window(rect: RECT) -> Result<HWND> {
    let class = w!("SoupDockStartMenu");
    // SAFETY: Standard Win32 class registration and popup window creation on the UI thread.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let wc = WNDCLASSW {
            lpfnWndProc: Some(start_menu_proc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: class,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        let hwnd = CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class,
            w!("SoupDock Start"),
            WS_POPUP,
            rect.left,
            rect.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
            None,
            None,
            Some(instance.into()),
            None,
        )?;
        Ok(hwnd)
    }
}

unsafe extern "system" fn start_menu_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_ACTIVATE | WM_MOUSEMOVE | WM_MOUSEWHEEL | WM_LBUTTONDOWN | WM_LBUTTONUP
        | WM_RBUTTONUP | WM_KEYDOWN | WM_CHAR | WM_TIMER | WM_ICONS_READY => {
            app::on_start_menu_message(hwnd, msg, w, l);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
}

/// Computes the popup rectangle centered above (or beside) the Dock and clamped
/// inside `work_area`.
pub fn popup_rect(
    screen: RECT,
    work_area: RECT,
    edge: DockEdge,
    dock_thickness_px: i32,
    width_px: i32,
    height_px: i32,
    gap_px: i32,
) -> RECT {
    let (mut left, mut top) = match edge {
        DockEdge::Bottom => (
            screen.left + (screen.right - screen.left - width_px) / 2,
            screen.bottom - dock_thickness_px - gap_px - height_px,
        ),
        DockEdge::Left => (
            screen.left + dock_thickness_px + gap_px,
            screen.top + (screen.bottom - screen.top - height_px) / 2,
        ),
        DockEdge::Right => (
            screen.right - dock_thickness_px - gap_px - width_px,
            screen.top + (screen.bottom - screen.top - height_px) / 2,
        ),
    };
    let margin = 8;
    let max_left = (work_area.right - margin - width_px).max(work_area.left + margin);
    let max_top = (work_area.bottom - margin - height_px).max(work_area.top + margin);
    left = left.clamp(work_area.left + margin, max_left);
    top = top.clamp(work_area.top + margin, max_top);
    RECT {
        left,
        top,
        right: left + width_px,
        bottom: top + height_px,
    }
}

fn filter_entries<'a>(catalog: &'a [AppCatalogEntry], query: &str) -> Vec<&'a AppCatalogEntry> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return catalog.iter().collect();
    }
    let mut prefix = Vec::new();
    let mut contains = Vec::new();
    for entry in catalog {
        let lower = entry.name.to_lowercase();
        if lower.starts_with(&q) {
            prefix.push(entry);
        } else if lower.contains(&q) {
            contains.push(entry);
        }
    }
    prefix.extend(contains);
    prefix
}

fn force_foreground(hwnd: HWND) {
    // SAFETY: Standard Win32 foreground transfer via `AttachThreadInput` when
    // triggered from a global keyboard hook or non-activating dock click.
    unsafe {
        let fg = GetForegroundWindow();
        let fg_tid = if fg.0.is_null() {
            0
        } else {
            GetWindowThreadProcessId(fg, None)
        };
        let cur_tid = GetCurrentThreadId();
        let attached =
            fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, true).as_bool();
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
        if attached {
            let _ = AttachThreadInput(cur_tid, fg_tid, false);
        }
    }
}

fn start_open_animation(
    gfx: &Gfx,
    root: &ContainerVisual,
    edge: DockEdge,
    rest_offset: Vector3,
    scale: f32,
) -> Result<()> {
    let c = &gfx.compositor;
    let duration = TimeSpan {
        // 260 ms in 100-nanosecond ticks
        Duration: 260 * 10_000,
    };
    let ease = c.CreateCubicBezierEasingFunction(
        Vector2 { X: 0.16, Y: 1.0 },
        Vector2 { X: 0.30, Y: 1.0 },
    )?;
    let delta = SLIDE_TRAVEL * scale;
    let start_offset = match edge {
        DockEdge::Bottom => Vector3 {
            X: rest_offset.X,
            Y: rest_offset.Y + delta,
            Z: 0.0,
        },
        DockEdge::Left => Vector3 {
            X: rest_offset.X - delta,
            Y: rest_offset.Y,
            Z: 0.0,
        },
        DockEdge::Right => Vector3 {
            X: rest_offset.X + delta,
            Y: rest_offset.Y,
            Z: 0.0,
        },
    };
    let offset_anim = c.CreateVector3KeyFrameAnimation()?;
    offset_anim.SetDuration(duration)?;
    offset_anim.InsertKeyFrame(0.0, start_offset)?;
    offset_anim.InsertKeyFrameWithEasingFunction(1.0, rest_offset, &ease)?;
    root.StartAnimation(h!("Offset"), &offset_anim)?;

    let opacity_anim = c.CreateScalarKeyFrameAnimation()?;
    opacity_anim.SetDuration(duration)?;
    opacity_anim.InsertKeyFrame(0.0, 0.35)?;
    opacity_anim.InsertKeyFrameWithEasingFunction(1.0, 1.0, &ease)?;
    root.StartAnimation(h!("Opacity"), &opacity_anim)?;
    Ok(())
}

/// Well-known everyday apps used to seed the Pinned grid when the user has not
/// customized `start_menu_pinned` yet (after matching their Dock pins).
const COMMON_PINS: &[&str] = &[
    "microsoft edge",
    "google chrome",
    "firefox",
    "file explorer",
    "settings",
    "terminal",
    "windows terminal",
    "word",
    "excel",
    "powerpoint",
    "notepad",
    "calculator",
    "paint",
    "snipping tool",
    "microsoft store",
    "photos",
    "task manager",
    "visual studio code",
    "zalo",
    "discord",
    "telegram",
    "spotify",
    "vlc media player",
];

fn matches_dock_pin(entry: &AppCatalogEntry, dock_pin: &str) -> bool {
    let pin_lower = dock_pin.to_ascii_lowercase();
    if entry.aumid.eq_ignore_ascii_case(dock_pin) || entry.target.eq_ignore_ascii_case(dock_pin) {
        return true;
    }
    if let Some(exe) = entry.exe_path.as_deref() {
        let exe_lower = exe.to_ascii_lowercase();
        if exe_lower == pin_lower {
            return true;
        }
        let pin_stem = Path::new(&pin_lower).file_stem().and_then(|s| s.to_str());
        let exe_stem = Path::new(&exe_lower).file_stem().and_then(|s| s.to_str());
        if let (Some(a), Some(b)) = (pin_stem, exe_stem)
            && !a.is_empty()
            && a == b
        {
            return true;
        }
    }
    false
}

fn match_pinned_id<'a>(catalog: &'a [AppCatalogEntry], key: &str) -> Option<&'a AppCatalogEntry> {
    catalog.iter().find(|e| {
        e.aumid.eq_ignore_ascii_case(key)
            || e.target.eq_ignore_ascii_case(key)
            || e.exe_path
                .as_deref()
                .is_some_and(|p| p.eq_ignore_ascii_case(key))
    })
}

fn pinned_entries<'a>(
    catalog: &'a [AppCatalogEntry],
    pinned: &[String],
    win_pinned: &[String],
    dock_pinned: &[String],
) -> Vec<&'a AppCatalogEntry> {
    if !pinned.is_empty() {
        let mut out = Vec::with_capacity(pinned.len());
        for key in pinned {
            if let Some(entry) = match_pinned_id(catalog, key) {
                out.push(entry);
            }
        }
        if !out.is_empty() {
            return out;
        }
    }

    if !win_pinned.is_empty() {
        let mut out = Vec::with_capacity(win_pinned.len());
        for key in win_pinned {
            if let Some(entry) = match_pinned_id(catalog, key)
                && !out
                    .iter()
                    .any(|e: &&AppCatalogEntry| e.aumid.eq_ignore_ascii_case(&entry.aumid))
            {
                out.push(entry);
            }
        }
        if !out.is_empty() {
            return out;
        }
    }

    // Fallback seed when neither custom pins nor Windows 11 start2.bin are available.
    let mut out: Vec<&'a AppCatalogEntry> = Vec::with_capacity(DEFAULT_SEED_COUNT);
    let mut push_unique = |entry: &'a AppCatalogEntry| {
        if out.len() < DEFAULT_SEED_COUNT
            && !out
                .iter()
                .any(|e| e.aumid.eq_ignore_ascii_case(&entry.aumid))
        {
            out.push(entry);
        }
    };
    for dock_pin in dock_pinned {
        if let Some(entry) = catalog.iter().find(|e| matches_dock_pin(e, dock_pin)) {
            push_unique(entry);
        }
    }
    for &wanted in COMMON_PINS {
        if let Some(entry) = catalog
            .iter()
            .find(|e| e.name.to_ascii_lowercase() == wanted)
        {
            push_unique(entry);
        }
    }
    if out.is_empty() {
        return catalog.iter().take(DEFAULT_SEED_COUNT).collect();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, aumid: &str) -> AppCatalogEntry {
        AppCatalogEntry {
            name: name.to_owned(),
            aumid: aumid.to_owned(),
            target: format!("shell:AppsFolder\\{aumid}"),
            exe_path: None,
        }
    }

    #[test]
    fn filter_ranks_prefix_matches_before_substring_matches() {
        let catalog = vec![
            entry("Windows Terminal", "wt"),
            entry("Termius", "termius"),
            entry("Calculator", "calc"),
        ];
        let matched = filter_entries(&catalog, "term");
        let names: Vec<&str> = matched.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["Termius", "Windows Terminal"]);
    }

    #[test]
    fn pinned_entries_preserves_order_and_seeds_when_empty() {
        let catalog = vec![entry("Alpha", "a"), entry("Beta", "b"), entry("Gamma", "c")];
        let seeded = pinned_entries(&catalog, &[], &[], &[]);
        assert_eq!(seeded.len(), 3);
        let from_win = pinned_entries(&catalog, &[], &["b".to_owned(), "c".to_owned()], &[]);
        assert_eq!(
            from_win.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            vec!["Beta", "Gamma"]
        );
        let custom = pinned_entries(&catalog, &["c".to_owned(), "a".to_owned()], &[], &[]);
        let names: Vec<&str> = custom.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["Gamma", "Alpha"]);
    }

    #[test]
    fn popup_rect_centers_above_bottom_dock_and_clamps_to_work_area() {
        let screen = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let work = RECT {
            left: 0,
            top: 28,
            right: 1920,
            bottom: 1080,
        };
        let r = popup_rect(screen, work, DockEdge::Bottom, 72, 560, 590, 14);
        assert_eq!(r.left, (1920 - 560) / 2);
        assert_eq!(r.bottom, 1080 - 72 - 14);
        assert_eq!(r.right - r.left, 560);
        assert_eq!(r.bottom - r.top, 590);
    }
}
