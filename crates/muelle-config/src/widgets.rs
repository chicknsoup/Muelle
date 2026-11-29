//! Desktop widget layout and preferences, kept under `widgets` in the shared
//! configuration file.

use serde::{Deserialize, Serialize};

use crate::search::{Hotkey, MOD_ALT};

/// Which widget a card displays.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WidgetKind {
    Calendar,
    SystemMonitor,
    Media,
    Notes,
    #[default]
    #[serde(other)]
    Clock,
}

/// Logical size preset (macOS-style 1×1, 2×1, 2×2 grid units).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WidgetSize {
    Medium,
    Large,
    #[default]
    #[serde(other)]
    Small,
}

impl WidgetSize {
    /// Width and height in logical pixels.
    #[must_use]
    pub const fn dimensions(self) -> (f32, f32) {
        match self {
            Self::Small => (168.0, 168.0),
            Self::Medium => (348.0, 168.0),
            Self::Large => (348.0, 348.0),
        }
    }
}

/// One placed widget instance on the desktop.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct WidgetItem {
    pub id: String,
    pub kind: WidgetKind,
    pub size: WidgetSize,
    /// Position in logical pixels relative to the primary monitor's work area.
    pub x: i32,
    pub y: i32,
    /// Optional user content (used by `WidgetKind::Notes`).
    pub note: String,
}

pub const DEFAULT_WIDGET_OVERLAY_HOTKEY: Hotkey = Hotkey {
    modifiers: MOD_ALT,
    key: b'W' as u32,
};

fn default_items() -> Vec<WidgetItem> {
    vec![
        WidgetItem {
            id: "clock-1".into(),
            kind: WidgetKind::Clock,
            size: WidgetSize::Small,
            x: 24,
            y: 24,
            note: String::new(),
        },
        WidgetItem {
            id: "calendar-1".into(),
            kind: WidgetKind::Calendar,
            size: WidgetSize::Small,
            x: 204,
            y: 24,
            note: String::new(),
        },
        WidgetItem {
            id: "system-1".into(),
            kind: WidgetKind::SystemMonitor,
            size: WidgetSize::Medium,
            x: 24,
            y: 204,
            note: String::new(),
        },
        WidgetItem {
            id: "media-1".into(),
            kind: WidgetKind::Media,
            size: WidgetSize::Medium,
            x: 24,
            y: 384,
            note: String::new(),
        },
        WidgetItem {
            id: "notes-1".into(),
            kind: WidgetKind::Notes,
            size: WidgetSize::Medium,
            x: 24,
            y: 564,
            note: "- [ ] Welcome to SoupDock Widgets\n- [ ] Press Alt+W for overlay\n- [ ] Drag to arrange".into(),
        },
    ]
}

/// Desktop widget system settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct WidgetsConfig {
    pub enabled: bool,
    pub locked: bool,
    pub snap_to_grid: bool,
    /// Global shortcut to toggle the topmost widget overlay (e.g. `Alt+W`).
    pub overlay_hotkey: String,
    pub items: Vec<WidgetItem>,
}

impl Default for WidgetsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            locked: false,
            snap_to_grid: true,
            overlay_hotkey: DEFAULT_WIDGET_OVERLAY_HOTKEY.describe(),
            items: default_items(),
        }
    }
}

impl WidgetsConfig {
    #[must_use]
    pub fn shortcut(&self) -> Option<Hotkey> {
        let trimmed = self.overlay_hotkey.trim();
        if trimmed.is_empty() {
            return None;
        }
        Hotkey::parse(trimmed)
    }

    #[must_use]
    pub fn sanitized(mut self) -> Self {
        let trimmed = self.overlay_hotkey.trim();
        if !trimmed.is_empty() {
            self.overlay_hotkey = Hotkey::parse(trimmed)
                .unwrap_or(DEFAULT_WIDGET_OVERLAY_HOTKEY)
                .describe();
        } else {
            self.overlay_hotkey.clear();
        }
        for (i, item) in self.items.iter_mut().enumerate() {
            if item.id.trim().is_empty() {
                item.id = format!("widget-{}", i + 1);
            }
            item.x = item.x.clamp(-16_000, 16_000);
            item.y = item.y.clamp(-16_000, 16_000);
        }
        self.items.truncate(24);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widgets_defaults_and_round_trip() -> Result<(), serde_json::Error> {
        let cfg = WidgetsConfig::default();
        assert!(cfg.enabled);
        assert_eq!(cfg.overlay_hotkey, "Alt+W");
        assert_eq!(cfg.shortcut(), Some(DEFAULT_WIDGET_OVERLAY_HOTKEY));
        assert_eq!(cfg.items.len(), 5);

        let json = serde_json::to_string(&cfg)?;
        let parsed: WidgetsConfig = serde_json::from_str(&json)?;
        assert_eq!(parsed, cfg);
        Ok(())
    }

    #[test]
    fn widgets_sanitize_invalid_hotkey_and_blank_ids() {
        let cfg = WidgetsConfig {
            overlay_hotkey: "invalid".into(),
            items: vec![WidgetItem {
                id: String::new(),
                kind: WidgetKind::Notes,
                size: WidgetSize::Medium,
                x: 99_999,
                y: -99_999,
                note: "hello".into(),
            }],
            ..WidgetsConfig::default()
        }
        .sanitized();
        assert_eq!(cfg.overlay_hotkey, "Alt+W");
        assert_eq!(cfg.items[0].id, "widget-1");
        assert_eq!(cfg.items[0].x, 16_000);
        assert_eq!(cfg.items[0].y, -16_000);
    }
}
