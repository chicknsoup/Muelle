import {
  type WidgetItem,
  type WidgetKind,
  type WidgetSize,
  type WidgetsConfig,
} from "./config";
import { Card, Row, Select, Toggle } from "./controls";
import type { Texts } from "./i18n";

interface WidgetsSectionProps {
  t: Texts;
  widgets: WidgetsConfig;
  onChange: (patch: Partial<WidgetsConfig>) => void;
}

const KINDS: readonly WidgetKind[] = ["clock", "calendar", "systemMonitor", "media", "notes"];
const HOTKEYS: readonly string[] = ["Alt+W", "Ctrl+Alt+W", "Alt+Q", "Ctrl+Shift+W", ""];

const DEFAULT_WIDGETS: WidgetsConfig = {
  enabled: true,
  locked: false,
  snapToGrid: true,
  overlayHotkey: "Alt+W",
  items: [
    { id: "clock-1", kind: "clock", size: "small", x: 24, y: 24, note: "" },
    { id: "calendar-1", kind: "calendar", size: "small", x: 204, y: 24, note: "" },
    { id: "system-1", kind: "systemMonitor", size: "medium", x: 24, y: 204, note: "" },
    { id: "media-1", kind: "media", size: "medium", x: 24, y: 384, note: "" },
    {
      id: "notes-1",
      kind: "notes",
      size: "medium",
      x: 24,
      y: 564,
      note: "- [ ] Welcome to SoupDock Widgets\n- [ ] Press Alt+W for overlay\n- [ ] Drag to arrange",
    },
  ],
};

function kindLabel(t: Texts, kind: WidgetKind): string {
  switch (kind) {
    case "clock":
      return t.widgetClock;
    case "calendar":
      return t.widgetCalendar;
    case "systemMonitor":
      return t.widgetSystemMonitor;
    case "media":
      return t.widgetMedia;
    case "notes":
      return t.widgetNotes;
  }
}

export function WidgetsSection({ t, widgets, onChange }: WidgetsSectionProps) {
  const addWidget = (kind: WidgetKind) => {
    const count = widgets.items.length;
    const size: WidgetSize = kind === "clock" || kind === "calendar" ? "small" : "medium";
    const id = `${kind}-${Date.now().toString(36)}`;
    const item: WidgetItem = {
      id,
      kind,
      size,
      x: 24 + (count % 3) * 36,
      y: 24 + (count % 5) * 36,
      note: kind === "notes" ? "- [ ] New note" : "",
    };
    onChange({ items: [...widgets.items, item] });
  };

  const updateItem = (id: string, patch: Partial<WidgetItem>) => {
    onChange({
      items: widgets.items.map((item) => (item.id === id ? { ...item, ...patch } : item)),
    });
  };

  const removeItem = (id: string) => {
    onChange({ items: widgets.items.filter((item) => item.id !== id) });
  };

  return (
    <>
      <Card>
        <Row label={t.widgetsEnabled} hint={t.widgetsEnabledHint}>
          <Toggle
            label={t.widgetsEnabled}
            checked={widgets.enabled}
            onChange={(enabled) => onChange({ enabled })}
          />
        </Row>
        <Row label={t.widgetsOverlayHotkey} hint={t.widgetsOverlayHotkeyHint}>
          <Select<string>
            label={t.widgetsOverlayHotkey}
            value={widgets.overlayHotkey}
            options={[...new Set([...HOTKEYS, widgets.overlayHotkey])].map((hk) => ({
              value: hk,
              label: hk || t.widgetsHotkeyOff,
            }))}
            onChange={(overlayHotkey) => onChange({ overlayHotkey })}
          />
        </Row>
        <Row label={t.widgetsLock} hint={t.widgetsLockHint}>
          <Toggle
            label={t.widgetsLock}
            checked={widgets.locked}
            onChange={(locked) => onChange({ locked })}
          />
        </Row>
        <Row label={t.widgetsSnap}>
          <Toggle
            label={t.widgetsSnap}
            checked={widgets.snapToGrid}
            onChange={(snapToGrid) => onChange({ snapToGrid })}
          />
        </Row>
      </Card>

      <Card title={t.widgetsAddGroup}>
        <div className="row row-stacked">
          <div className="push-group" style={{ flexWrap: "wrap", gap: "8px" }}>
            {KINDS.map((kind) => (
              <button
                key={kind}
                type="button"
                className="push"
                onClick={() => addWidget(kind)}
              >
                + {kindLabel(t, kind)}
              </button>
            ))}
          </div>
        </div>
      </Card>

      <Card title={t.widgetsActiveGroup}>
        {widgets.items.map((item) => (
          <div key={item.id}>
            <Row label={kindLabel(t, item.kind)} hint={`${item.x}, ${item.y}`}>
              <div className="push-group">
                <Select<WidgetSize>
                  label={`${kindLabel(t, item.kind)} size`}
                  value={item.size}
                  options={[
                    { value: "small", label: t.widgetSizeSmall },
                    { value: "medium", label: t.widgetSizeMedium },
                    { value: "large", label: t.widgetSizeLarge },
                  ]}
                  onChange={(size) => updateItem(item.id, { size })}
                />
                <button type="button" className="push" onClick={() => removeItem(item.id)}>
                  {t.searchRemove}
                </button>
              </div>
            </Row>
            {item.kind === "notes" ? (
              <div className="row row-stacked">
                <textarea
                  className="text-input"
                  rows={3}
                  aria-label={t.widgetNotes}
                  value={item.note}
                  onChange={(event) => updateItem(item.id, { note: event.target.value })}
                />
              </div>
            ) : null}
          </div>
        ))}
        <Row label={t.widgetsReset}>
          <button
            type="button"
            className="push"
            onClick={() => onChange({ items: DEFAULT_WIDGETS.items })}
          >
            {t.widgetsResetAction}
          </button>
        </Row>
      </Card>
    </>
  );
}

export { DEFAULT_WIDGETS };
