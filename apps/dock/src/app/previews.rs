//! Window preview dwell, presentation and stable ordering tests.

use anyhow::Result;
use muelle_core::magnify::magnify;
use windows::Win32::{
    Foundation::POINT,
    UI::WindowsAndMessaging::{GetCursorPos, KillTimer, SetTimer},
};

use crate::{
    multi_window_view::{self, MultiWindowView},
    scene::Theme,
};

use super::{
    App, HIDE_DELAY_MS, HIDE_TIMER, PREVIEW_DWELL_MS, PREVIEW_TIMER, Role,
    input::group_is_foreground, window_of,
};

fn should_skip_preview(window_count: usize, is_foreground: bool) -> bool {
    window_count == 1 && is_foreground
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PreviewSource {
    Primary,
    Secondary(usize),
}

impl App {
    pub(super) fn preview_windows_for(
        &self,
        id: &str,
        filter_monitor: Option<windows::Win32::Foundation::RECT>,
    ) -> Vec<isize> {
        if let Some(hwnd) = window_of(id) {
            return self
                .windows
                .iter()
                .any(|w| w.hwnd == hwnd)
                .then_some(hwnd)
                .into_iter()
                .collect();
        }
        let mut list = self.preview_order.windows_of(&self.windows, id);
        if let Some(m) = filter_monitor {
            list.retain(|&hwnd| {
                self.windows
                    .iter()
                    .any(|w| w.hwnd == hwnd && w.monitor == m)
            });
        }
        list
    }

    fn preview_target(&self) -> Option<(&str, usize, PreviewSource)> {
        if self.menu_open
            || self.weather.popup.is_some()
            || self.press.is_some()
            || self.drag.is_some()
            || self.drag_over
            || self.fullscreen
            || self.switching
            || !self.flights.is_empty()
            || crate::genie_funnel::busy()
            || self.group_view.is_some()
        {
            return None;
        }
        let (index, entry, source, filter_monitor) = if self.hovering {
            let index = self.hovered?;
            let entry = self.entries.get(index)?;
            (
                index,
                entry,
                PreviewSource::Primary,
                self.primary_filter_monitor(),
            )
        } else {
            let (dock_idx, dock) = self
                .secondary_docks
                .iter()
                .enumerate()
                .find(|(_, d)| d.is_hovering())?;
            let (index, entry) = dock.hovered_entry()?;
            let filter = (self.config.dock_displays == muelle_config::DockDisplays::PerMonitor)
                .then_some(dock.screen);
            (index, entry, PreviewSource::Secondary(dock_idx), filter)
        };
        let id = entry.id.as_deref()?;
        let (first, count) = match entry.role {
            Role::App if entry.running => {
                let mut iter = self
                    .windows
                    .iter()
                    .filter(|window| {
                        window.app_id == id && filter_monitor.is_none_or(|m| window.monitor == m)
                    })
                    .map(|window| window.hwnd);
                let first = iter.next()?;
                let count = if iter.next().is_some() { 2 } else { 1 };
                (first, count)
            }
            Role::Window => {
                let first =
                    window_of(id).filter(|&hwnd| self.windows.iter().any(|w| w.hwnd == hwnd))?;
                (first, 1)
            }
            _ => return None,
        };
        let is_foreground =
            count == 1 && group_is_foreground(&[first], muelle_shell::tracker::foreground_window());
        (!should_skip_preview(count, is_foreground)).then_some((id, index, source))
    }

    pub(super) fn aim_preview(&mut self) {
        let target = self.preview_target().map(|(id, _, _)| id);
        if let Some(picker) = &self.preview {
            if target.is_none_or(|id| id == picker.app_id) {
                if self.preview_candidate.take().is_some() {
                    // SAFETY: The timer belongs to our UI window.
                    unsafe {
                        let _ = KillTimer(Some(self.input), PREVIEW_TIMER);
                    }
                }
                return;
            }
            // Do not dismiss the open preview immediately when the pointer
            // brushes past an adjacent dock icon on a fast diagonal path to a
            // preview card; only switch after dwelling on the new icon.
            if target == self.preview_candidate.as_deref() {
                return;
            }
            self.preview_candidate = target.map(str::to_owned);
            // SAFETY: The timer belongs to our UI window.
            unsafe { SetTimer(Some(self.input), PREVIEW_TIMER, PREVIEW_DWELL_MS, None) };
            return;
        }
        if target == self.preview_candidate.as_deref() {
            return;
        }
        let candidate = target.map(str::to_owned);
        self.close_preview();
        if candidate.is_some() {
            // SAFETY: The timer belongs to our UI window.
            unsafe { SetTimer(Some(self.input), PREVIEW_TIMER, PREVIEW_DWELL_MS, None) };
            self.preview_candidate = candidate;
        }
    }

    pub(super) fn close_preview(&mut self) {
        if self.preview_candidate.take().is_none() && self.preview.is_none() {
            return;
        }
        // SAFETY: The timer belongs to our UI window.
        unsafe {
            let _ = KillTimer(Some(self.input), PREVIEW_TIMER);
        }
        for dock in &mut self.secondary_docks {
            dock.set_hide_label(false);
        }
        if self.preview.take().is_some() && self.config.hides_automatically() && !self.hovering {
            unsafe { SetTimer(Some(self.input), HIDE_TIMER, HIDE_DELAY_MS, None) };
        }
    }

    pub(super) fn preview_tick(&mut self) -> Result<()> {
        let mut point = POINT::default();
        // SAFETY: Read-only pointer and window queries on the UI thread.
        if unsafe { GetCursorPos(&mut point) }.is_err() {
            self.close_preview();
            return Ok(());
        }
        if self.preview_candidate.is_none() {
            return Ok(());
        }
        // SAFETY: End the one-shot dwell before creating the preview.
        unsafe {
            let _ = KillTimer(Some(self.input), PREVIEW_TIMER);
        }
        let Some(candidate) = self.preview_candidate.take() else {
            return Ok(());
        };
        if self
            .preview
            .as_ref()
            .is_some_and(|picker| picker.app_id == candidate)
        {
            return Ok(());
        }
        let Some((id, index, source)) = self.preview_target() else {
            return Ok(());
        };
        let expected_hwnd = match source {
            PreviewSource::Primary => self.input,
            PreviewSource::Secondary(dock_idx) => match self.secondary_docks.get(dock_idx) {
                Some(dock) => dock.input_hwnd(),
                None => return Ok(()),
            },
        };
        if id != candidate
            || unsafe { windows::Win32::UI::WindowsAndMessaging::WindowFromPoint(point) }
                != expected_hwnd
        {
            return Ok(());
        }
        let (anchor, screen, edge, scale, theme, filter_monitor) = match source {
            PreviewSource::Primary => {
                let Some(stage) = &self.stage else {
                    return Ok(());
                };
                let state = magnify(
                    &stage.layout,
                    self.cursor,
                    self.amount.value,
                    &stage.magnifier,
                );
                let rect = &state.rects[index];
                (
                    stage.screen_rect(*rect),
                    stage.key.screen,
                    stage.frame.edge,
                    stage.scale,
                    Theme::new(stage.key.look),
                    self.primary_filter_monitor(),
                )
            }
            PreviewSource::Secondary(dock_idx) => {
                let Some(dock) = self.secondary_docks.get(dock_idx) else {
                    return Ok(());
                };
                let Some(anchor) = dock.screen_rect_for(index) else {
                    return Ok(());
                };
                let filter = (self.config.dock_displays == muelle_config::DockDisplays::PerMonitor)
                    .then_some(dock.screen);
                (
                    anchor,
                    dock.screen,
                    dock.edge(),
                    dock.scale,
                    Theme::new(crate::appearance::current()),
                    filter,
                )
            }
        };
        let windows = self.preview_windows_for(&candidate, filter_monitor);
        if windows.is_empty() {
            return Ok(());
        }
        self.preview = Some(
            MultiWindowView::show(
                &self.gfx,
                candidate,
                windows,
                &multi_window_view::Anchor {
                    icon: anchor,
                    screen,
                    edge,
                },
                scale,
                theme,
            )?
            .with_monitor(filter_monitor),
        );
        if let PreviewSource::Secondary(dock_idx) = source
            && let Some(dock) = self.secondary_docks.get_mut(dock_idx)
        {
            dock.set_hide_label(true);
        }
        // The view owns its animation and dismissal timer while it is open.
        self.render()?;
        Ok(())
    }
}

#[cfg(test)]
mod preview_order_tests {
    use super::super::PreviewOrder;
    use super::should_skip_preview;
    use muelle_shell::tracker::TrackedWindow;

    #[test]
    fn skips_preview_only_for_single_foreground_window() {
        assert!(should_skip_preview(1, true));
        assert!(!should_skip_preview(1, false));
        assert!(!should_skip_preview(2, true));
        assert!(!should_skip_preview(2, false));
        assert!(!should_skip_preview(0, true));
    }

    fn window(hwnd: isize, app: &str, minimized: bool) -> TrackedWindow {
        TrackedWindow {
            hwnd,
            app_id: app.into(),
            minimized,
            monitor: Default::default(),
        }
    }

    #[test]
    fn activation_and_minimizing_do_not_move_preview_cards() {
        let mut order = PreviewOrder::default();
        order.update(&[
            window(3, "browser", false),
            window(2, "browser", false),
            window(1, "browser", false),
        ]);
        let current = [
            window(1, "browser", false),
            window(3, "browser", true),
            window(2, "browser", false),
        ];
        order.update(&current);
        assert_eq!(order.windows_of(&current, "browser"), vec![1, 2, 3]);
        assert_eq!(
            current[0].hwnd, 1,
            "activation order must remain independent"
        );
    }

    #[test]
    fn newly_opened_windows_append_and_closed_windows_leave_no_stale_positions() {
        let mut order = PreviewOrder::default();
        order.update(&[window(2, "browser", false), window(1, "browser", false)]);
        let current = [window(3, "browser", false), window(1, "browser", false)];
        order.update(&current);
        assert_eq!(order.windows_of(&current, "browser"), vec![1, 3]);
        let current = [
            window(2, "browser", false),
            window(3, "browser", false),
            window(1, "browser", false),
        ];
        order.update(&current);
        assert_eq!(order.windows_of(&current, "browser"), vec![1, 3, 2]);
    }

    #[test]
    fn app_groups_keep_their_order_when_other_apps_change() {
        let mut order = PreviewOrder::default();
        order.update(&[
            window(3, "editor", false),
            window(2, "browser", false),
            window(1, "browser", false),
        ]);
        let current = [
            window(4, "editor", false),
            window(2, "browser", false),
            window(1, "browser", false),
        ];
        order.update(&current);
        assert_eq!(order.windows_of(&current, "browser"), vec![1, 2]);
        assert_eq!(order.windows_of(&current, "editor"), vec![4]);
        order.update(&[]);
        assert!(order.0.is_empty());
    }
}
