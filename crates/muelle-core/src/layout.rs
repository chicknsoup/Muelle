#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemKind {
    Icon,
    Separator,
}

/// Dock dimensions in caller-selected logical or physical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    pub icon: f32,
    pub gap: f32,
    pub padding: f32,
    /// Optional explicit dock thickness (height on bottom, width on sides).
    /// When `None`, defaults to `icon + 2 * padding`.
    pub dock_height: Option<f32>,
    pub separator_width: f32,
    pub separator_margin: f32,
}

impl Metrics {
    pub const DEFAULT: Self = Self {
        icon: 48.0,
        // Windows icons fill their square; unlike macOS icons, they have no
        // built-in margin, so the dock provides the spacing.
        gap: 12.0,
        padding: 9.0,
        dock_height: None,
        separator_width: 1.0,
        separator_margin: 7.0,
    };

    #[must_use]
    pub fn scaled(self, scale: f32) -> Self {
        Self {
            icon: self.icon * scale,
            gap: self.gap * scale,
            padding: self.padding * scale,
            dock_height: self.dock_height.map(|height| height * scale),
            // Keep the divider at least one pixel wide so it remains visible.
            separator_width: (self.separator_width * scale).max(1.0),
            separator_margin: self.separator_margin * scale,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slot {
    pub kind: ItemKind,
    pub rect: Rect,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub width: f32,
    /// End of the elastic app strip. A fixed trailing widget adds to `width`
    /// without stretching its own space during icon magnification.
    pub elastic_width: f32,
    pub height: f32,
    pub slots: Vec<Slot>,
}

impl Layout {
    /// Expands the dock to at least `min_width`. Items from the first separator
    /// onward (Recents, Downloads, Recycle Bin, etc.) stay anchored to the
    /// right edge, while the leading app icons are centered in the remaining
    /// space.
    pub fn widen_centered(&mut self, min_width: f32) {
        let extra = min_width - self.width;
        if extra <= 0.0 {
            return;
        }
        let app_shift = (extra * 0.5).round();
        let right_shift = extra.round();
        let split = self
            .slots
            .iter()
            .position(|slot| slot.kind == ItemKind::Separator);
        match split {
            Some(idx) => {
                for slot in &mut self.slots[..idx] {
                    slot.rect.x += app_shift;
                }
                for slot in &mut self.slots[idx..] {
                    slot.rect.x += right_shift;
                }
            }
            None => {
                for slot in &mut self.slots {
                    slot.rect.x += app_shift;
                }
            }
        }
        self.width += right_shift;
        self.elastic_width += right_shift;
    }
}

/// ```
/// use muelle_core::layout::{ItemKind, Metrics, layout};
/// let result = layout(&[ItemKind::Icon, ItemKind::Icon], &Metrics::DEFAULT);
/// assert_eq!(result.width, 9.0 + 48.0 + 12.0 + 48.0 + 9.0);
/// ```
#[must_use]
pub fn layout(items: &[ItemKind], metrics: &Metrics) -> Layout {
    let m = metrics;
    let height = m
        .dock_height
        .map_or(m.icon + 2.0 * m.padding, |custom| custom.max(m.icon));
    let cross_padding = (height - m.icon) * 0.5;
    let mut x = m.padding;
    let slots: Vec<Slot> = items
        .iter()
        .map(|&kind| {
            let rect = match kind {
                ItemKind::Icon => Rect {
                    x,
                    y: cross_padding,
                    width: m.icon,
                    height: m.icon,
                },
                ItemKind::Separator => Rect {
                    x: x + m.separator_margin,
                    y: cross_padding + m.icon * 0.1,
                    width: m.separator_width,
                    height: m.icon * 0.8,
                },
            };
            x += match kind {
                ItemKind::Icon => m.icon,
                ItemKind::Separator => m.separator_width + 2.0 * m.separator_margin,
            } + m.gap;
            Slot { kind, rect }
        })
        .collect();

    let content_end = if slots.is_empty() { x } else { x - m.gap };
    Layout {
        width: content_end + m.padding,
        elastic_width: content_end + m.padding,
        height,
        slots,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const M: Metrics = Metrics::DEFAULT;

    #[test]
    fn layout_should_be_only_padding_when_empty() {
        let result = layout(&[], &M);
        assert_eq!(
            (result.width, result.height),
            (2.0 * M.padding, M.icon + 2.0 * M.padding)
        );
    }

    #[test]
    fn layout_should_not_add_trailing_gap_after_last_icon() {
        let result = layout(&[ItemKind::Icon; 3], &M);
        assert_eq!(result.width, 3.0 * M.icon + 2.0 * M.gap + 2.0 * M.padding);
    }

    #[test]
    fn layout_should_space_icons_by_icon_plus_gap() {
        let result = layout(&[ItemKind::Icon; 2], &M);
        assert_eq!(
            result.slots[1].rect.x - result.slots[0].rect.x,
            M.icon + M.gap
        );
    }

    #[test]
    fn layout_should_center_separator_line_in_its_slot() {
        let result = layout(&[ItemKind::Icon, ItemKind::Separator, ItemKind::Icon], &M);
        let (left, line, right) = (
            result.slots[0].rect,
            result.slots[1].rect,
            result.slots[2].rect,
        );
        assert_eq!(
            line.x - (left.x + left.width),
            right.x - (line.x + line.width)
        );
    }

    #[test]
    fn widen_centered_keeps_trailing_section_right_aligned_and_centers_apps() {
        let mut l = layout(
            &[
                ItemKind::Icon,
                ItemKind::Icon,
                ItemKind::Separator,
                ItemKind::Icon,
            ],
            &M,
        );
        let orig_width = l.width;
        let orig_app0 = l.slots[0].rect.x;
        let orig_sep = l.slots[2].rect.x;
        let orig_trailing = l.slots[3].rect.x;

        l.widen_centered(orig_width + 100.0);

        assert_eq!(l.width, orig_width + 100.0);
        assert_eq!(l.slots[0].rect.x, orig_app0 + 50.0);
        assert_eq!(l.slots[2].rect.x, orig_sep + 100.0);
        assert_eq!(l.slots[3].rect.x, orig_trailing + 100.0);
    }

    #[test]
    fn layout_should_keep_icons_inside_dock_height() {
        let result = layout(&[ItemKind::Icon], &M);
        let rect = result.slots[0].rect;
        assert_eq!(rect.y + rect.height + M.padding, result.height);
    }

    #[test]
    fn scaled_should_keep_separator_at_least_one_pixel() {
        assert_eq!(M.scaled(0.5).separator_width, 1.0);
    }

    #[test]
    fn custom_dock_height_centers_icons_and_never_shrinks_below_icon() {
        let taller = Metrics {
            icon: 40.0,
            dock_height: Some(80.0),
            ..M
        };
        let result = layout(&[ItemKind::Icon], &taller);
        assert_eq!(result.height, 80.0);
        assert_eq!(result.slots[0].rect.y, 20.0);

        let shorter = Metrics {
            icon: 48.0,
            dock_height: Some(32.0),
            ..M
        };
        let clamped = layout(&[ItemKind::Icon], &shorter);
        assert_eq!(clamped.height, 48.0);
        assert_eq!(clamped.slots[0].rect.y, 0.0);
    }
}
