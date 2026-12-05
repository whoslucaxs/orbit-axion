#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod audio_worker;
mod color_picker;
mod editor;
mod executor;
mod feedback;
mod icon_catalog;
mod icons;
#[cfg(debug_assertions)]
mod interaction_test;
mod smoke;
mod storage;
mod supervision;
mod updater;
use audio_worker::{AudioKey, AudioWorker, Request};
use orbit_core::{
    FOLDER_BUTTON_RADIUS, Gesture, direction, folder_centers, icon_at, icon_center, model::*,
};
use orbit_windows::{self as native, Hooks, Input, Point, services};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::{
    ComponentHandle, ModelRc, VecModel,
    winit_030::{
        WinitWindowAccessor,
        winit::{self, platform::windows::WindowAttributesExtWindows},
    },
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{Arc, atomic::Ordering, mpsc::Receiver},
    time::{Duration, Instant},
};
use windows::Win32::Foundation::HWND;
slint::include_modules!();
struct Session {
    hooks: Hooks,
    events: Receiver<Input>,
    press: Instant,
    gesture: Gesture,
    wheel_slot: Option<usize>,
    submenu_hover: Option<(usize, Instant)>,
    folders: Vec<OpenFolder>,
    center: Point,
    scale: f64,
    held: bool,
    selected: Option<usize>,
    last_read: Instant,
    profile: String,
    stack: Vec<String>,
    slots: [Option<Slot>; 8],
    query: String,
    origin: usize,
}
const OVERLAY_SIZE: f64 = 460.0;

struct OpenFolder {
    source: usize,
    actions: Vec<Slot>,
    centers: Vec<(f64, f64)>,
    opened_at: Option<Point>,
}

impl Session {
    fn slot(&self, index: usize) -> Option<&Slot> {
        if index < self.slots.len() {
            self.slots[index].as_ref()
        } else {
            self.folders.last()?.actions.get(index - self.slots.len())
        }
    }

    fn hit(&self, x: f64, y: f64) -> Option<usize> {
        if let Some(folder) = self.folders.last()
            && let Some(index) = folder
                .centers
                .iter()
                .position(|&(cx, cy)| (x - cx).hypot(y - cy) <= FOLDER_BUTTON_RADIUS)
        {
            return Some(self.slots.len() + index);
        }
        icon_at(x, y)
    }
}

struct State {
    hwnd: Option<isize>,
    session: Option<Session>,
    executor: executor::Executor,
    audio: AudioWorker,
    config: Config,
    store: storage::Store,
    profile: usize,
    menu: usize,
    slot: usize,
    steps: Vec<MacroStep>,
    automatic: bool,
    paused: bool,
    safe: bool,
    active_timer: Rc<slint::Timer>,
    wake: Arc<dyn Fn() + Send + Sync>,
    last_foreground: usize,
    cpu_ticks: u64,
    last_metrics: Instant,
    opened: Instant,
    latency_ms: f64,
    updater: updater::Updater,
    latest: Option<updater::Asset>,
    endpoints: Vec<(String, String)>,
    keyboard_codes: Vec<u32>,
    feedback: feedback::Feedback,
    writer: storage::Writer,
    icons: icons::Icons,
}
fn hwnd(raw: isize) -> HWND {
    HWND(raw as *mut std::ffi::c_void)
}
fn monitor_scale(p: Point) -> f64 {
    native::scale_at(p).unwrap_or(1.0)
}
fn color(value: &str) -> slint::Color {
    u32::from_str_radix(value.trim_start_matches('#'), 16)
        .map(|v| slint::Color::from_rgb_u8((v >> 16) as u8, (v >> 8) as u8, v as u8))
        .unwrap_or_default()
}
fn menu_color(value: &str) -> slint::Color {
    if value.len() == 9 {
        let rgba = u32::from_str_radix(&value[1..], 16).unwrap_or_default();
        slint::Color::from_argb_u8(
            rgba as u8,
            (rgba >> 24) as u8,
            (rgba >> 16) as u8,
            (rgba >> 8) as u8,
        )
    } else {
        color(value)
    }
}
fn menu_style_from_ui(ui: &Editor) -> MenuStyle {
    MenuStyle {
        background: ui.get_menu_background_hex().trim().to_string(),
        surface: ui.get_menu_surface_hex().trim().to_string(),
        icons: ui.get_menu_icons_hex().trim().to_string(),
        text: ui.get_menu_text_hex().trim().to_string(),
        muted: ui.get_menu_muted_hex().trim().to_string(),
        border: ui.get_menu_border_hex().trim().to_string(),
        title: ui.get_menu_title_hex().trim().to_string(),
        selection_background: ui.get_menu_selection_background_hex().trim().to_string(),
        selection_icon: ui.get_menu_selection_icon_hex().trim().to_string(),
        selection_border: ui.get_menu_selection_border_hex().trim().to_string(),
        shadow: ui.get_menu_shadow_hex().trim().to_string(),
        opacity: ui.get_menu_opacity() / 100.0,
        center_background: ui.get_menu_center_background_hex().to_string(),
        center_border: ui.get_menu_center_border_hex().to_string(),
        glass_highlight: ui.get_menu_glass_highlight_hex().to_string(),
        center_radius: ui.get_menu_center_radius(),
        liquid_glass: ui.get_menu_liquid_glass(),
        glass_strength: ui.get_menu_glass_strength() / 100.0,
    }
}
fn preview_background(ui: &Editor, ring: &Ring) {
    ui.global::<Ink>()
        .set_liquid_glass(ui.get_app_liquid_glass());
    let value = ui.get_background_hex().trim().to_string();
    if value.is_empty() || valid_color(&value) {
        let ink = ui.global::<Ink>();
        ink.set_custom_background(!value.is_empty());
        if !value.is_empty() {
            ink.set_background_color(color(&value));
        }
    }
    if valid_color(&ui.get_accent_hex()) {
        ui.global::<Ink>().set_accent(color(&ui.get_accent_hex()));
    }
    let style = menu_style_from_ui(ui);
    for ink in [ui.global::<MenuInk>(), ring.global::<MenuInk>()] {
        if valid_menu_color(&style.background) {
            ink.set_background(menu_color(&style.background));
        }
        if valid_menu_color(&style.surface) {
            ink.set_surface(menu_color(&style.surface));
        }
        if valid_menu_color(&style.icons) {
            ink.set_icons(menu_color(&style.icons));
        }
        if valid_menu_color(&style.text) {
            ink.set_text(menu_color(&style.text));
        }
        if valid_menu_color(&style.muted) {
            ink.set_muted(menu_color(&style.muted));
        }
        if valid_menu_color(&style.border) {
            ink.set_border(menu_color(&style.border));
        }
        if valid_menu_color(&style.title) {
            ink.set_title(menu_color(&style.title));
        }
        if valid_menu_color(&style.selection_background) {
            ink.set_selection_background(menu_color(&style.selection_background));
        }
        if valid_menu_color(&style.selection_icon) {
            ink.set_selection_icon(menu_color(&style.selection_icon));
        }
        if valid_menu_color(&style.selection_border) {
            ink.set_selection_border(menu_color(&style.selection_border));
        }
        if valid_menu_color(&style.shadow) {
            ink.set_shadow(menu_color(&style.shadow));
        }
        ink.set_opacity(style.opacity);
        if valid_menu_color(&style.center_background) {
            ink.set_center_background(menu_color(&style.center_background));
        }
        if valid_menu_color(&style.center_border) {
            ink.set_center_border(menu_color(&style.center_border));
        }
        if valid_menu_color(&style.glass_highlight) {
            ink.set_glass_highlight(menu_color(&style.glass_highlight));
        }
        ink.set_center_radius(style.center_radius);
        ink.set_liquid_glass(style.liquid_glass);
        ink.set_glass_strength(style.glass_strength);
    }
    color_picker::update_swatches(ui);
}
fn glyph(name: &str) -> &'static str {
    if let Some(entry) = icon_catalog::find(name) {
        return &entry.glyph;
    }
    match name {
        "volume" => "\u{e767}",
        "mic" => "\u{e720}",
        "play" => "\u{e768}",
        "folder" => "\u{e8b7}",
        "copy" => "\u{e8c8}",
        "paste" => "\u{e77f}",
        "window" => "\u{e740}",
        "settings" => "\u{e713}",
        "menu" => "\u{e700}",
        "link" => "\u{e71b}",
        "text" => "\u{e8d2}",
        "keyboard" => "\u{e765}",
        "system" => "\u{e7e8}",
        "macro" => "\u{e945}",
        _ => "\u{e710}",
    }
}
fn items(slots: &[Option<Slot>; 8], icons: &mut icons::Icons) -> ModelRc<RingItem> {
    ModelRc::new(VecModel::from(main_ring_items(slots, icons)))
}
fn main_ring_items(slots: &[Option<Slot>; 8], icons: &mut icons::Icons) -> Vec<RingItem> {
    slots
        .iter()
        .enumerate()
        .map(|(index, slot)| ring_item(slot.as_ref(), icon_center(index), false, icons))
        .collect()
}
fn ring_item(
    slot: Option<&Slot>,
    (x, y): (f64, f64),
    outer: bool,
    icons: &mut icons::Icons,
) -> RingItem {
    let name = slot.map_or("", |s| s.icon.as_str());
    RingItem {
        outer,
        icon_id: name.into(),
        x: x as f32,
        y: y as f32,
        glyph: glyph(name).into(),
        family: icon_catalog::find(name)
            .map_or("Segoe Fluent Icons", |entry| entry.family.as_str())
            .into(),
        custom_icon: slot.is_some_and(|s| s.color.is_some()),
        custom_background: slot.is_some_and(|s| s.background_color.is_some()),
        custom_border: slot.is_some_and(|s| s.border_color.is_some()),
        background_color: slot
            .and_then(|s| s.background_color.as_deref())
            .map(menu_color)
            .unwrap_or_default(),
        border_color: slot
            .and_then(|s| s.border_color.as_deref())
            .map(menu_color)
            .unwrap_or_default(),
        label: slot.map_or("Vazia / Empty", |s| s.name.as_str()).into(),
        image: if std::path::Path::new(name).is_absolute() {
            icons.get(
                name,
                slot.map_or_else(IconFilters::default, |s| s.icon_filters),
            )
        } else {
            slint::Image::default()
        },
        filled: slot.is_some(),
        tint: slot
            .and_then(|s| s.color.as_deref())
            .map(menu_color)
            .unwrap_or_default(),
    }
}

fn render_ring(session: &Session, ring: &Ring, icons: &mut icons::Icons) {
    let mut model = main_ring_items(&session.slots, icons);
    if let Some(folder) = session.folders.last() {
        model.extend(
            folder
                .actions
                .iter()
                .zip(&folder.centers)
                .map(|(slot, &center)| ring_item(Some(slot), center, true, icons)),
        );
    }
    ring.set_items(ModelRc::new(VecModel::from(model)));
    ring.set_folder_source(
        session
            .folders
            .last()
            .map_or(-1, |folder| folder.source as i32),
    );
    session.hooks.shared.radius.store(
        ((if session.folders.is_empty() {
            180.0
        } else {
            OVERLAY_SIZE / 2.0
        }) * session.scale)
            .round() as i32,
        Ordering::Relaxed,
    );
}

fn audio_key(action: &Action) -> Option<(AudioKey, f32)> {
    if let Action::Volume {
        provider,
        target,
        bus,
        step,
        endpoint,
    } = action
    {
        Some((
            AudioKey {
                potato: provider == "voicemeeter_potato",
                target: *target,
                bus: *bus,
                endpoint: endpoint.clone(),
            },
            *step,
        ))
    } else {
        None
    }
}
fn close(state: &mut State, ring: &Ring) {
    if state.config.settings.sounds
        && state
            .session
            .as_ref()
            .is_some_and(|s| s.hooks.shared.active.load(Ordering::Acquire))
    {
        state.feedback.play(1);
    }
    if let Some(s) = state.session.as_mut() {
        s.hooks.shared.active.store(false, Ordering::Release);
        s.held = false;
    }
    state.active_timer.stop();
    let _ = ring.hide();
    ring.set_selected(-1);
    ring.set_level("".into());
}
fn point(s: &Session, p: Point) -> (f64, f64) {
    (
        (p.x - s.center.x) as f64 / s.scale,
        (p.y - s.center.y) as f64 / s.scale,
    )
}
fn refresh_ring(state: &mut State, ring: &Ring) {
    if let Some(s) = state.session.as_mut() {
        let Some(profile) = state.config.profiles.iter().find(|p| p.id == s.profile) else {
            return;
        };
        s.folders.clear();
        if s.query.is_empty() {
            s.slots = state
                .config
                .effective_slots(profile, s.stack.last().unwrap());
        } else {
            let hits = state.config.search(profile, &s.query);
            s.slots = std::array::from_fn(|i| hits.get(i).cloned());
        }
        render_ring(s, ring, &mut state.icons);
        ring.set_profile_name(profile.name.clone().into());
        ring.set_query(s.query.clone().into());
        ring.set_level("".into());
    }
}
fn choose(state: &mut State, ui: &Editor, ring: &Ring, selected: Option<usize>, clicked: bool) {
    let Some(s) = state.session.as_ref() else {
        return;
    };
    let Some(index) = selected else {
        if !s.folders.is_empty() {
            let s = state.session.as_mut().unwrap();
            s.folders.pop();
            s.selected = None;
            s.submenu_hover = None;
            ring.set_selected(-1);
            render_ring(s, ring, &mut state.icons);
        } else if s.stack.len() > 1 {
            let s = state.session.as_mut().unwrap();
            s.stack.pop();
            s.query.clear();
            refresh_ring(state, ring);
        } else {
            close(state, ring);
        }
        return;
    };
    let Some(slot) = s.slot(index).cloned() else {
        return;
    };
    let origin = s.origin;
    match &slot.action {
        Action::Folder {
            click_only: true, ..
        } if !clicked => {}
        Action::Folder { menu, .. } => {
            let actions: Vec<_> = state
                .config
                .menu(menu)
                .into_iter()
                .flat_map(|menu| menu.slots.iter().flatten().cloned())
                .collect();
            let s = state.session.as_mut().unwrap();
            let (source, anchor) = if index < s.slots.len() {
                s.folders.clear();
                (index, icon_center(index))
            } else {
                let folder = s.folders.last().unwrap();
                (folder.source, folder.centers[index - s.slots.len()])
            };
            let bounds = native::monitor_bounds(s.center).map(|rect| {
                [
                    f64::from(rect.left - s.center.x) / s.scale,
                    f64::from(rect.top - s.center.y) / s.scale,
                    f64::from(rect.right - s.center.x) / s.scale,
                    f64::from(rect.bottom - s.center.y) / s.scale,
                ]
            });
            let centers = folder_centers(anchor, actions.len(), bounds);
            s.folders.push(OpenFolder {
                source,
                actions,
                centers,
                opened_at: native::cursor().ok(),
            });
            s.submenu_hover = None;
            s.selected = None;
            s.wheel_slot = None;
            s.gesture.reset_remainder();
            ring.set_selected(-1);
            ring.set_level("".into());
            render_ring(s, ring, &mut state.icons);
        }
        Action::Submenu {
            click_only: true, ..
        } if !clicked => {}
        Action::Submenu { menu, .. } => {
            let s = state.session.as_mut().unwrap();
            s.stack.push(menu.clone());
            s.query.clear();
            s.submenu_hover = None;
            s.selected = None;
            s.gesture.reset_remainder();
            refresh_ring(state, ring);
            ring.set_selected(-1);
        }
        Action::Settings => {
            close(state, ring);
            let _ = ui.show();
        }
        Action::Volume { .. } => {
            let (key, _) = audio_key(&slot.action).unwrap();
            if slot.confirm {
                close(state, ring);
                if rfd::MessageDialog::new()
                    .set_title("Orbit Axion")
                    .set_description("Alternar mute deste alvo?")
                    .set_buttons(rfd::MessageButtons::YesNo)
                    .show()
                    != rfd::MessageDialogResult::Yes
                {
                    return;
                }
            } else {
                close(state, ring);
            }
            state.audio.request(Request::Mute(key));
        }
        _ => {
            close(state, ring);
            if !state.executor.run(slot, origin) {
                ui.set_status("Executor ocupado. Cancele a macro ou tente novamente.".into());
            }
        }
    }
}
fn search(state: &mut State, ring: &Ring) {
    refresh_ring(state, ring);
    if let Some(s) = state.session.as_mut() {
        s.selected = Some(0);
        ring.set_selected(0);
    }
}
fn process(state: &mut State, ui: &Editor, ring: &Ring, event: Input) {
    let Some(s) = state.session.as_mut() else {
        return;
    };
    if !matches!(event, Input::Press { .. } | Input::Learned(_))
        && !s.hooks.shared.active.load(Ordering::Acquire)
    {
        return;
    }
    match event {
        Input::Press {
            point: p,
            foreground,
            at,
        } => {
            if native::foreground() != foreground {
                return;
            }
            if s.hooks.shared.active.load(Ordering::Acquire) {
                if state.config.settings.hold
                    && !(state.config.settings.keyboard_key.is_none()
                        && state.config.settings.mouse_button == 3
                        && !s.held)
                {
                    s.held = true;
                    s.press = at;
                    s.gesture.reset();
                } else {
                    let (x, y) = point(s, p);
                    let hit = s.hit(x, y);
                    choose(state, ui, ring, hit, true);
                }
                return;
            }
            let Some(raw) = state.hwnd else {
                return;
            };
            let exe = services::executable(foreground).unwrap_or_default();
            let profile = if state.automatic {
                state.config.profile_for(&exe)
            } else {
                &state.config.profiles[state.profile]
            };
            if !profile.enabled {
                return;
            }
            s.profile = profile.id.clone();
            s.stack = vec![profile.menu.clone()];
            s.query.clear();
            s.origin = foreground;
            s.center = p;
            s.scale = monitor_scale(p) * state.config.settings.size as f64 / 360.0;
            ring.set_zoom(state.config.settings.size / 360.0);
            s.press = at;
            s.gesture.reset();
            s.held = true;
            s.selected = None;
            s.hooks.shared.origin.store(foreground, Ordering::Relaxed);
            s.hooks.shared.center_x.store(p.x, Ordering::Relaxed);
            s.hooks.shared.center_y.store(p.y, Ordering::Relaxed);
            s.hooks
                .shared
                .radius
                .store((180.0 * s.scale).round() as i32, Ordering::Relaxed);
            refresh_ring(state, ring);
            ring.set_selected(-1);
            if let Err(e) = ring.show() {
                ui.set_status(e.to_string().into());
                return;
            }
            let s = state.session.as_mut().unwrap();
            if let Err(e) =
                native::show_overlay(hwnd(raw), p, (OVERLAY_SIZE * s.scale).round() as i32)
            {
                ui.set_status(e.to_string().into());
                close(state, ring);
                return;
            }
            s.hooks.shared.active.store(true, Ordering::Release);
            if state.config.settings.sounds {
                state.feedback.play(0);
            }
            state.latency_ms = s.press.elapsed().as_secs_f64() * 1000.0;
            let weak = ui.as_weak();
            state.active_timer.start(
                slint::TimerMode::Repeated,
                Duration::from_millis(16),
                move || {
                    if let Some(ui) = weak.upgrade() {
                        ui.invoke_pump();
                    }
                },
            );
        }
        Input::Learned(trigger) => {
            close(state, ring);
            let label = if let Some(key) = trigger.checked_sub(KEYBOARD_TRIGGER_BASE) {
                state.config.settings.keyboard_key = Some(key);
                ui.set_trigger_source(1);
                ui.set_keyboard_key(key as i32);
                if !state.keyboard_codes.contains(&key) {
                    state.keyboard_codes.push(key);
                    ui.set_keyboard_options(ModelRc::new(VecModel::from(
                        state
                            .keyboard_codes
                            .iter()
                            .map(|&key| format!("{} · 0x{key:02X}", services::key_name(key)).into())
                            .collect::<Vec<_>>(),
                    )));
                }
                ui.set_keyboard_index(
                    state
                        .keyboard_codes
                        .iter()
                        .position(|&value| value == key)
                        .unwrap_or(0) as i32,
                );

                let name = services::key_name(key);
                ui.set_keyboard_name(name.clone().into());
                name
            } else {
                state.config.settings.keyboard_key = None;
                state.config.settings.mouse_button = trigger;
                ui.set_trigger_source(0);
                ui.set_mouse_button(trigger as i32);
                ["Meio", "Mouse 4", "Mouse 5", "Esquerdo", "Direito"][trigger as usize].to_string()
            };
            let _ = state.writer.save(state.config.clone());
            ui.set_status(format!("Acionamento configurado: {label}").into());
        }
        Input::Release {
            point: released,
            at,
        } => {
            let held = s.held;
            s.held = false;
            if held
                && state.config.settings.hold
                && (at.saturating_duration_since(s.press)
                    >= Duration::from_millis(state.config.settings.hold_ms)
                    || s.stack.len() > 1
                    || !s.folders.is_empty())
            {
                if s.gesture.release(Some(0)).is_none() {
                    close(state, ring);
                } else {
                    let selected = if s.query.is_empty() {
                        let (x, y) = point(s, released);
                        if s.folders.is_empty() {
                            direction(x, y, state.config.settings.gesture_distance())
                        } else {
                            s.hit(x, y)
                        }
                    } else {
                        s.selected
                    };
                    choose(state, ui, ring, selected, false);
                    close(state, ring);
                }
            }
        }
        Input::Select(p) => {
            let (x, y) = point(s, p);
            let hit = s.hit(x, y);
            choose(state, ui, ring, hit, true);
        }
        Input::Wheel { point: p, delta } => {
            let (x, y) = point(s, p);
            if let Some(i) = s.hit(x, y)
                && let Some(slot) = s.slot(i)
                && let Some((key, step)) = audio_key(&slot.action)
            {
                if s.wheel_slot != Some(i) {
                    s.gesture.reset_remainder();
                    s.wheel_slot = Some(i);
                }
                let steps = s.gesture.wheel(delta, true);
                if steps != 0
                    && !state
                        .audio
                        .request(Request::Adjust(key, steps as f32 * step))
                {
                    ring.set_level("Fila de áudio ocupada".into());
                }
            } else {
                s.gesture.wheel(delta, false);
                s.wheel_slot = None;
            }
        }
        Input::Escape | Input::Outside => close(state, ring),
        Input::ImeUnavailable => {
            ring.set_query("IME: use o mouse / use the mouse".into());
        }
        Input::Character(ch) => {
            if s.query.chars().count() < 64 {
                s.query.push(ch);
                search(state, ring);
            }
        }
        Input::Text(text) => {
            let room = 64usize.saturating_sub(s.query.chars().count());
            s.query.extend(text.chars().take(room));
            search(state, ring);
        }
        Input::Backspace => {
            s.query.pop();
            search(state, ring);
        }
        Input::Navigate(delta) => {
            let count = s.slots.len() + s.folders.last().map_or(0, |folder| folder.actions.len());
            let first = if count > s.slots.len() {
                s.slots.len()
            } else {
                0
            };
            let indices: Vec<_> = (first..count)
                .filter(|&index| s.slot(index).is_some())
                .collect();
            if !indices.is_empty() {
                let current = s
                    .selected
                    .and_then(|index| indices.iter().position(|&i| i == index));
                let next = current.map_or(if delta < 0 { indices.len() - 1 } else { 0 }, |index| {
                    (index as i32 + delta).rem_euclid(indices.len() as i32) as usize
                });
                s.selected = Some(indices[next]);
                ring.set_selected(indices[next] as i32);
            }
        }
        Input::Enter => {
            let selected = s.selected;
            choose(state, ui, ring, selected, true);
        }
    }
}
fn arm(state: &mut State, ui: &Editor, ring: &Ring) {
    close(state, ring);
    state.session = None;
    if state.paused || state.safe || state.hwnd.is_none() {
        ui.set_status(if state.safe {
            "Modo seguro: captura desativada".into()
        } else {
            "Captura pausada".into()
        });
        return;
    }
    match Hooks::start_with_wake(
        state.config.settings.activation_code(),
        true,
        state.wake.clone(),
    ) {
        Ok((hooks, events)) => {
            hooks.shared.beat();
            hooks.shared.ready.store(true, Ordering::Release);
            state.session = Some(Session {
                hooks,
                events,
                press: Instant::now(),
                gesture: Gesture::default(),
                wheel_slot: None,
                submenu_hover: None,
                folders: Vec::new(),
                center: Point::default(),
                scale: 1.0,
                held: false,
                selected: None,
                last_read: Instant::now(),
                profile: "global".into(),
                stack: vec![],
                slots: Default::default(),
                query: String::new(),
                origin: 0,
            });
            ui.set_status("Captura ativa. Abra o anel com o botão ou tecla escolhido.".into());
        }
        Err(e) => {
            state.paused = true;
            ui.set_status(e.into());
        }
    }
    ui.set_armed(!state.paused && !state.safe);
}
fn pump(state: &mut State, ui: &Editor, ring: &Ring) {
    while let Ok(result) = state.audio.labels.try_recv() {
        if let Ok((strips, buses)) = result {
            ui.set_strip_labels(ModelRc::new(VecModel::from(
                strips.into_iter().map(Into::into).collect::<Vec<_>>(),
            )));
            ui.set_bus_labels(ModelRc::new(VecModel::from(
                buses.into_iter().map(Into::into).collect::<Vec<_>>(),
            )));
        }
    }
    while let Ok(result) = state.audio.devices.try_recv() {
        match result {
            Ok(devices) => {
                state.endpoints = devices;
                for slot in state
                    .config
                    .menus
                    .iter()
                    .flat_map(|m| m.slots.iter().flatten())
                {
                    if let Action::Volume {
                        provider,
                        endpoint: Some(id),
                        ..
                    } = &slot.action
                        && provider == "windows"
                        && !state.endpoints.iter().any(|e| &e.0 == id)
                    {
                        state
                            .endpoints
                            .push((id.clone(), "Indisponível · saída salva".into()));
                    }
                }

                let mut names = vec!["Padrão / Default".into()];
                names.extend(state.endpoints.iter().map(|d| d.1.clone().into()));
                ui.set_audio_endpoints(ModelRc::new(VecModel::from(names)));
                if let Some(slot) = &state.config.menus[state.menu].slots[state.slot]
                    && let Action::Volume { endpoint, .. } = &slot.action
                {
                    ui.set_audio_endpoint(
                        endpoint
                            .as_ref()
                            .and_then(|id| state.endpoints.iter().position(|e| &e.0 == id))
                            .map_or(0, |i| i as i32 + 1),
                    );
                }
            }
            Err(e) => ui.set_status(e.into()),
        }
    }

    if state.icons.poll() {
        editor::preview_slot(ui, state);
        if let Some(s) = &state.session {
            render_ring(s, ring, &mut state.icons);
        }
    }
    while let Ok(reply) = state.writer.replies.try_recv() {
        match reply {
            storage::Reply::Saved(result) => ui.set_status(match result {
                Ok(()) => if ui.get_en() {
                    "Saved locally"
                } else {
                    "Salvo localmente"
                }
                .into(),
                Err(e) => format!("Falha ao salvar: {e}").into(),
            }),
            storage::Reply::Exported(result) => ui.set_status(match result {
                Ok(()) => "Arquivo exportado localmente".into(),
                Err(e) => e.into(),
            }),
            storage::Reply::Logs(text) => ui.set_technical_log(text.into()),
            storage::Reply::Icon(result, menu, slot, executable, target) => {
                if state.config.menus[state.menu].id != menu
                    || state.slot != slot
                    || target.as_ref().is_some_and(|target| {
                        ui.get_target() != target.as_str()
                            || ui.get_icon_source_target() != target.as_str()
                    })
                {
                    continue;
                }
                ui.set_icon_loading(false);
                match result {
                    Ok(path) => {
                        ui.set_icon_name(path.into());
                        editor::set_icon_filters(
                            ui,
                            IconFilters {
                                grayscale: if executable { 100 } else { 0 },
                                ..Default::default()
                            },
                        );
                        ui.set_icon_color("".into());
                        editor::preview_slot(ui, state);
                        if executable && target.is_none() {
                            ui.set_page(6);
                        }
                        ui.set_status(
                            "Ícone importado. Ajuste os filtros e clique em Salvar ação.".into(),
                        );
                    }
                    Err(e) => {
                        ui.set_icon_source_target("".into());
                        ui.set_status(e.into());
                    }
                }
            }
            storage::Reply::Imported(result) => match result {
                Ok(config) => {
                    close(state, ring);
                    state.config = *config;
                    state.automatic = state.config.settings.automatic_profiles;
                    state.profile = state
                        .config
                        .profiles
                        .iter()
                        .position(|p| p.id == state.config.settings.manual_profile)
                        .unwrap_or(0);
                    state.menu = state
                        .config
                        .menus
                        .iter()
                        .position(|m| m.id == state.config.profiles[state.profile].menu)
                        .unwrap_or(0);
                    editor::refresh(ui, state);
                    arm(state, ui, ring);
                    ui.set_status("Importação/restauração concluída; configuração anterior preservada em backup.".into());
                }
                Err(e) => ui.set_status(e.into()),
            },
        }
    }

    if state.hwnd.is_none()
        && let Some(result) = ring.window().with_winit_window(|window| {
            let handle = window.window_handle().map_err(|e| e.to_string())?;
            let RawWindowHandle::Win32(h) = handle.as_raw() else {
                return Err::<isize, String>("Handle não Win32".into());
            };
            let raw = h.hwnd.get();
            native::prepare_overlay(hwnd(raw)).map_err(|e| e.to_string())?;
            Ok(raw)
        })
    {
        match result {
            Ok(raw) => {
                state.hwnd = Some(raw);
                arm(state, ui, ring);
            }
            Err(e) => ui.set_status(e.into()),
        }
    }
    let foreground = native::foreground();
    if let Some(s) = state.session.as_ref() {
        s.hooks.shared.beat();
        let allowed = if let Some(exe) = services::executable(foreground) {
            let p = if state.automatic {
                state.config.profile_for(&exe)
            } else {
                &state.config.profiles[state.profile]
            };
            if p.enabled { foreground } else { usize::MAX }
        } else {
            usize::MAX
        };
        s.hooks
            .shared
            .allowed_origin
            .store(allowed, Ordering::Relaxed);
    }
    let events: Vec<_> = state
        .session
        .as_ref()
        .map(|s| s.events.try_iter().take(128).collect())
        .unwrap_or_default();
    for e in events {
        process(state, ui, ring, e);
    }
    // Opening/showing windows can dispatch native events; use a fresh foreground snapshot.
    let foreground = native::foreground();
    let mut should_close = false;
    let mut enter_submenu = None;
    if let Some(s) = state.session.as_mut() {
        if !s.hooks.shared.ready.load(Ordering::Acquire) {
            should_close = true;
            state.paused = true;
        }
        if s.hooks.shared.active.load(Ordering::Acquire) {
            if foreground != s.origin {
                should_close = true;
            }
            if s.query.is_empty()
                && let Ok(p) = native::cursor()
            {
                let (x, y) = point(s, p);
                let hit = s.hit(x, y);
                if hit != s.wheel_slot {
                    s.gesture.reset_remainder();
                    s.wheel_slot = None;
                }
                let previous = s.selected;
                s.selected = if s.folders.is_empty() && state.config.settings.hold && s.held {
                    direction(x, y, state.config.settings.gesture_distance())
                } else {
                    hit
                };
                ring.set_selected(s.selected.map_or(-1, |i| i as i32));
                if let Some(folder) = s.folders.last_mut()
                    && folder.opened_at.is_some_and(|start| {
                        f64::from(start.x - p.x).hypot(f64::from(start.y - p.y)) >= 8.0 * s.scale
                    })
                {
                    folder.opened_at = None;
                }
                let candidate = s.selected.filter(|&i| {
                    s.slot(i).is_some_and(|slot| match slot.action {
                        Action::Folder {
                            click_only: false, ..
                        } => {
                            hit == Some(i)
                                && s.folders.last().is_none_or(|folder| {
                                    folder.source != i && folder.opened_at.is_none()
                                })
                        }
                        Action::Submenu {
                            click_only: false, ..
                        } => state.config.settings.hold && s.held,
                        _ => false,
                    })
                });
                if let Some(i) = candidate {
                    match s.submenu_hover {
                        Some((previous, since)) if previous == i => {
                            if since.elapsed() >= Duration::from_millis(300) {
                                enter_submenu = Some(i);
                            }
                        }
                        _ => s.submenu_hover = Some((i, Instant::now())),
                    }
                } else {
                    s.submenu_hover = None;
                }

                if previous != s.selected && s.selected.is_some() && state.config.settings.sounds {
                    state.feedback.play(2);
                }
                if let Some(i) = hit
                    && let Some(slot) = s.slot(i)
                    && let Some((key, _)) = audio_key(&slot.action)
                {
                    if s.last_read.elapsed() >= Duration::from_millis(150) {
                        s.last_read = Instant::now();
                        state.audio.request(Request::Read(key));
                    }
                } else {
                    ring.set_level("".into());
                }
            }
        }
    }
    if should_close {
        close(state, ring);
    } else if let Some(index) = enter_submenu {
        choose(state, ui, ring, Some(index), false);
    }
    while let Ok(reply) = state.audio.replies.try_recv() {
        if let Some(s) = state.session.as_ref()
            && let Some(index) = s.selected
            && s.slot(index)
                .and_then(|s| audio_key(&s.action))
                .is_some_and(|(key, _)| key == reply.key)
        {
            ring.set_level(match reply.result {
                Ok(level) => level.to_string().into(),
                Err(_) => "Indisponível / Unavailable".into(),
            });
        }
    }
    while let Ok(result) = state.executor.replies.try_recv() {
        if state.config.settings.sounds {
            state.feedback.play(if result.is_ok() { 3 } else { 4 });
        }
        ui.set_status(match result {
            Ok(()) => if ui.get_en() {
                "Action completed"
            } else {
                "Ação concluída"
            }
            .into(),
            Err(e) => {
                let _ = state.writer.request(storage::Job::Log("executor_error"));
                e.into()
            }
        });
    }
    while let Ok(reply) = state.updater.replies.try_recv() {
        match reply {
            updater::Reply::Checked(result) => match result {
                Ok(Some(release)) => {
                    state.latest = release
                        .assets
                        .into_iter()
                        .find(|a| a.name.ends_with(".msi"));
                    ui.set_update_status(
                        format!(
                            "Nova versão: {}. Instalação somente após sua aprovação.",
                            release.tag_name
                        )
                        .into(),
                    );
                }
                Ok(None) => ui.set_update_status("Versão atualizada".into()),
                Err(e) => ui.set_update_status(e.into()),
            },
            updater::Reply::Downloaded(result) => match result {
                Ok(path) => match std::process::Command::new("msiexec.exe")
                    .arg("/i")
                    .arg(path)
                    .spawn()
                {
                    Ok(_) => {
                        let _ = slint::quit_event_loop();
                    }
                    Err(e) => ui.set_update_status(e.to_string().into()),
                },
                Err(e) => ui.set_update_status(e.into()),
            },
        }
    }
    if state.last_metrics.elapsed() >= Duration::from_secs(1) {
        if ui.get_page() == 3 {
            let _ = state.writer.request(storage::Job::Logs);
        }
        let interval = state.last_metrics.elapsed().as_secs_f64();
        let ticks = services::cpu_ticks();
        let cpu = (ticks.saturating_sub(state.cpu_ticks) as f64
            / 10_000_000.0
            / interval
            / std::thread::available_parallelism().map_or(1, |n| n.get()) as f64
            * 100.0)
            .clamp(0.0, 100.0);
        state.cpu_ticks = ticks;
        state.last_metrics = Instant::now();
        let light = match state.config.settings.theme.as_str() {
            "light" => true,
            "dark" => false,
            _ => services::light_theme(),
        };
        ui.global::<Ink>().set_light(light);
        preview_background(ui, ring);
        let accent = color(&ui.get_accent_hex());
        ui.global::<Ink>().set_accent(accent);
        let _ = i_slint_backend_selector::with_global_context(|ctx| ctx.set_accent_color(accent));
        ui.set_diagnostic(format!("Orbit Axion {}\nRAM: {} MB · CPU: {:.2}% · Abertura: {:.2} ms\nConfiguração: {}\nCaptura: {} · Sessão: {} s\nSem telemetria e sem histórico de ações.",env!("CARGO_PKG_VERSION"),services::memory_mb(),cpu,state.latency_ms,state.store.directory.display(),if state.paused||state.safe{"pausada"}else{"ativa"},state.opened.elapsed().as_secs()).into());
    }
    state.last_foreground = foreground;
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().collect();
    if args.iter().any(|a| a == "--uninstall-settings") {
        let _ = services::set_startup(false, &std::env::current_exe()?);
        let root = std::path::PathBuf::from(
            std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA ausente")?,
        );
        let path = root.join("OrbitAxion");
        if path.exists()&&rfd::MessageDialog::new().set_title("Orbit Axion").set_description("Apagar suas configurações, ícones, backups e logs locais? Escolha Não para mantê-los.").set_buttons(rfd::MessageButtons::YesNo).show()==rfd::MessageDialogResult::Yes {
            let resolved=std::fs::canonicalize(&path)?;let parent=std::fs::canonicalize(&root)?;
            if resolved.parent()!=Some(parent.as_path())||resolved.file_name()!=Some(std::ffi::OsStr::new("OrbitAxion")){return Err("Diretório de dados inesperado; remoção bloqueada".into());}
            std::fs::remove_dir_all(resolved)?;
        }
        return Ok(());
    }
    if let Some(code) = supervision::run(&args)? {
        std::process::exit(code);
    }
    let smoke_enabled = args.iter().any(|a| a == "--smoke-test");
    let ui_test = args.iter().any(|a| a == "--ui-test");
    let safe = ui_test || args.iter().any(|a| a == "--safe-mode");
    let background = args.iter().any(|a| a == "--background");
    let instance = if smoke_enabled || ui_test {
        None
    } else {
        match services::Instance::acquire(!background || safe)? {
            Some(i) => Some(i),
            None => return Ok(()),
        }
    };
    native::enable_per_monitor_dpi();
    let creating_overlay = Rc::new(Cell::new(false));
    let overlay_attributes = creating_overlay.clone();
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .with_winit_window_attributes_hook(move |attrs| {
            // Slint supplies the application name here; component titles arrive later.
            if overlay_attributes.get() {
                attrs
                    .with_active(false)
                    .with_visible(false)
                    .with_skip_taskbar(true)
                    .with_decorations(false)
                    .with_transparent(true)
                    .with_window_level(winit::window::WindowLevel::AlwaysOnTop)
            } else {
                attrs.with_transparent(true)
            }
        })
        .select()?;
    let ui = Editor::new()?;
    // Pinned with Slint: override this process's accent, never the Windows setting.
    i_slint_backend_selector::with_global_context(|ctx| {
        ctx.set_accent_color(slint::Color::from_rgb_u8(0, 172, 172))
    })?;
    creating_overlay.set(true);
    let ring = Ring::new();
    creating_overlay.set(false);
    let ring = ring?;
    let tray = Tray::new()?;
    if smoke_enabled || ui_test {
        tray.hide()?;
    }
    let weak = ui.as_weak();
    let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        let _ = weak.upgrade_in_event_loop(|ui| ui.invoke_pump());
    });
    let store = if smoke_enabled || ui_test {
        storage::Store::at(
            std::env::current_dir()?
                .join("target")
                .join(format!("self-test-{}", std::process::id())),
        )?
    } else {
        storage::Store::open()?
    };
    let (mut config, notice) = match store.load() {
        Ok(value) => value,
        Err(e) if safe => (Config::default(), Some(e)),
        Err(e) => {
            rfd::MessageDialog::new()
                .set_title("Orbit Axion")
                .set_description(&e)
                .show();
            return Err(e.into());
        }
    };
    storage::materialize_menu_style(&mut config);
    if ui_test {
        assert_eq!(ui.global::<AppBrand>().get_icon().size().width, 256);
        config.settings.mouse_button = 2;
        config.settings.keyboard_key = Some(0x7c);
        config.settings.sound_volume = 17;
        config.settings.size = 420.0;
        config.settings.startup = true;
        config.settings.background_color = "#464545".into();
        config.settings.opacity = 0.37;
        config.settings.liquid_glass = true;
        config.settings.menu_style = Some(MenuStyle {
            background: "#5c2040".into(),
            liquid_glass: true,
            glass_strength: 0.65,
            opacity: 0.8,
            ..MenuStyle::default()
        });
    }
    let automatic = config.settings.automatic_profiles;
    let selected_profile = config
        .profiles
        .iter()
        .position(|p| p.id == config.settings.manual_profile)
        .unwrap_or(0);
    let selected_menu = config
        .menus
        .iter()
        .position(|m| m.id == config.profiles[selected_profile].menu)
        .unwrap_or(0);
    let audio = AudioWorker::start(wake.clone());
    let executor = executor::Executor::start(audio.client());
    let state = Rc::new(RefCell::new(State {
        hwnd: None,
        session: None,
        audio,
        updater: updater::Updater::start(wake.clone()),
        latest: None,
        endpoints: vec![],
        keyboard_codes: vec![],
        feedback: feedback::Feedback::new(config.settings.sound_volume),
        writer: storage::Writer::start(store.clone(), wake.clone()),
        icons: icons::Icons::new(wake.clone()),
        executor,
        automatic,
        profile: selected_profile,
        config,
        store,
        menu: selected_menu,
        slot: 0,
        steps: vec![],
        paused: smoke_enabled || ui_test,
        safe,
        active_timer: Rc::new(slint::Timer::default()),
        wake,
        last_foreground: 0,
        cpu_ticks: services::cpu_ticks(),
        last_metrics: Instant::now() - Duration::from_secs(2),
        opened: Instant::now(),
        latency_ms: 0.0,
    }));
    editor::connect(&ui, &ring, &tray, state.clone());
    editor::refresh(&ui, &mut state.borrow_mut());
    preview_background(&ui, &ring);
    state.borrow().audio.request(Request::Devices);
    state.borrow().audio.request(Request::Labels);
    if !smoke_enabled && !ui_test && !state.borrow().safe && state.borrow().config.settings.updates
    {
        ui.invoke_check_updates();
    }
    if let Some(notice) = notice {
        ui.set_notice(notice.into());
    }
    {
        let state = state.clone();
        let weak = ui.as_weak();
        let ring = ring.as_weak();
        ui.on_pump(move || {
            if let (Some(ui), Some(ring)) = (weak.upgrade(), ring.upgrade())
                && let Ok(mut state) = state.try_borrow_mut()
            {
                pump(&mut state, &ui, &ring);
            }
        });
    }
    {
        let state = state.clone();
        let weak = ui.as_weak();
        let ring = ring.as_weak();
        ui.window().on_close_requested(move || {
            if let Some(ring) = ring.upgrade() {
                close(&mut state.borrow_mut(), &ring);
            }
            if let Some(ui) = weak.upgrade() {
                ui.set_status("Orbit continua na bandeja do sistema.".into());
            }
            slint::CloseRequestResponse::HideWindow
        });
    }
    let idle = slint::Timer::default();
    {
        let weak = ui.as_weak();
        let tray = tray.as_weak();
        idle.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(100),
            move || {
                if instance
                    .as_ref()
                    .is_some_and(services::Instance::take_editor_request)
                    && let Some(tray) = tray.upgrade()
                {
                    tray.invoke_open_editor();
                }
                if let Some(ui) = weak.upgrade() {
                    ui.invoke_pump();
                }
            },
        );
    }
    let ui_timer = slint::Timer::default();
    if ui_test {
        ui.set_page(2);
        let weak = ui.as_weak();
        let test_tray = tray.as_weak();
        #[cfg(debug_assertions)]
        let test_state = state.clone();
        #[cfg(debug_assertions)]
        let test_ring = ring.as_weak();
        ui_timer.start(
            slint::TimerMode::SingleShot,
            Duration::from_millis(250),
            move || {
                if let Some(ui) = weak.upgrade() {
                    if background {
                        assert!(!ui.window().is_visible());
                        test_tray.upgrade().unwrap().invoke_open_editor();
                        assert!(ui.window().is_visible());
                        let frame = ui
                            .window()
                            .take_snapshot()
                            .expect("background editor frame");
                        let first = &frame.as_bytes()[..4];
                        assert!(
                            frame
                                .as_bytes()
                                .chunks_exact(4)
                                .any(|pixel| pixel[3] > 0 && pixel != first)
                        );
                        println!("BACKGROUND EDITOR OK: opened and rendered from the tray");
                    }
                    assert_eq!(
                        ui.get_mouse_button(),
                        2,
                        "button changed during page creation"
                    );
                    assert_eq!(ui.get_trigger_source(), 1);
                    assert_eq!(ui.get_keyboard_key(), 0x7c);
                    assert_eq!(ui.get_keyboard_name(), "F13");
                    assert!(ui.get_keyboard_index() > 0);
                    let f8 = services::keyboard_choices()
                        .iter()
                        .position(|&key| key == 0x77)
                        .unwrap() as i32;
                    ui.invoke_select_keyboard_key(f8);
                    assert_eq!(ui.get_keyboard_key(), 0x77);
                    assert_eq!(ui.get_keyboard_name(), "F8");
                    let f13 = services::keyboard_choices()
                        .iter()
                        .position(|&key| key == 0x7c)
                        .unwrap() as i32;
                    ui.invoke_select_keyboard_key(f13);
                    assert_eq!(ui.get_keyboard_key(), 0x7c);

                    assert_eq!(ui.get_menu_size(), 420);
                    assert_eq!(ui.get_sound_volume(), 17.0);
                    assert!(ui.get_startup());
                    assert_eq!(ui.get_background_hex(), "#464545");
                    assert!((ui.get_glass_strength() - 37.0).abs() < 0.01);
                    assert!(ui.global::<Ink>().get_custom_background());
                    assert_eq!(ui.global::<Ink>().get_background_color(), color("#464545"));
                    assert_eq!(ui.get_menu_background_hex(), "#5c2040");
                    assert_eq!(ui.get_menu_opacity(), 80.0);
                    #[cfg(debug_assertions)]
                    {
                        let mut expected =
                            serde_json::to_value(&test_state.borrow().config.settings).unwrap();
                        ui.set_menu_text_hex("#DDEEFF".into());
                        ui.invoke_save_menu_style();
                        let mut actual =
                            serde_json::to_value(&test_state.borrow().config.settings).unwrap();
                        actual.as_object_mut().unwrap().remove("menu_style");
                        expected.as_object_mut().unwrap().remove("menu_style");
                        assert_eq!(
                            actual, expected,
                            "saving menu colors changed app preferences"
                        );
                    }

                    assert_eq!(
                        ui.global::<MenuInk>().get_background(),
                        menu_color("#5c2040")
                    );
                    color_picker::set(&ui, 201, "#00884480".into());
                    ui.invoke_color_opacity(201, 50.0);
                    assert_eq!(ui.get_button_background(), "#00884480");
                    color_picker::set(&ui, 202, "#FFAA00AA".into());
                    color_picker::set(&ui, 200, "#DFDEDCFF".into());
                    {
                        use slint::Model as _;
                        for id in ["brand:voicemeeter", "brand:chatgpt"] {
                            ui.invoke_choose_icon(id.into());
                            assert_eq!(ui.get_icon_name(), id);
                            assert!(ui.get_items().iter().any(|item| item.icon_id == id));
                            ui.invoke_save_slot();
                            #[cfg(debug_assertions)]
                            assert_eq!(
                                test_state.borrow().config.menus[0].slots[0]
                                    .as_ref()
                                    .unwrap()
                                    .icon,
                                id
                            );
                        }
                    }
                    ui.invoke_choose_icon("bi:alarm".into());
                    assert_eq!(ui.get_icon_name(), "bi:alarm");
                    ui.invoke_save_slot();
                    #[cfg(debug_assertions)]
                    {
                        let s = test_state.borrow();
                        assert_eq!(
                            s.config.menus[0].slots[0]
                                .as_ref()
                                .unwrap()
                                .background_color
                                .as_deref(),
                            Some("#00884480")
                        );
                        assert_eq!(
                            s.config.menus[0].slots[0].as_ref().unwrap().icon,
                            "bi:alarm"
                        );
                    }
                    ui.set_icon_query("home".into());
                    ui.set_icon_library(2);
                    icon_catalog::refresh(&ui);
                    assert!(ui.get_icon_count() > 0);
                    ui.set_page(2);
                    println!("UI TEST OK: hidden-page settings preserve their loaded values");
                    #[cfg(debug_assertions)]
                    if let Some(ring) = test_ring.upgrade() {
                        interaction_test::run(ui.as_weak(), ring.as_weak(), test_state.clone(), 0);
                        return;
                    }
                    let _ = slint::quit_event_loop();
                }
            },
        );
    }
    let smoke_result = Rc::new(RefCell::new(None));
    let smoke_timer = slint::Timer::default();
    if smoke_enabled {
        let state = state.clone();
        let ring = ring.as_weak();
        let result = smoke_result.clone();
        let mut smoke = smoke::Smoke::new();
        smoke_timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(20),
            move || {
                if let Some(ring) = ring.upgrade()
                    && let Some(r) = smoke.tick(state.borrow().hwnd, &ring)
                {
                    *result.borrow_mut() = Some(r);
                    let _ = slint::quit_event_loop();
                }
            },
        );
    }
    if !smoke_enabled && (!background || (safe && !ui_test)) {
        ui.show()?;
    }
    let weak = ring.as_weak();
    slint::spawn_local(async move {
        if let Some(ring) = weak.upgrade()
            && let Err(e) = ring.window().winit_window().await
        {
            eprintln!("{e}");
        }
    })?;
    slint::run_event_loop()?;
    idle.stop();
    smoke_timer.stop();
    state.borrow_mut().active_timer.stop();
    state.borrow_mut().session = None;
    state
        .borrow()
        .executor
        .cancel
        .store(true, Ordering::Release);
    if smoke_enabled {
        smoke_result
            .borrow_mut()
            .take()
            .unwrap_or_else(|| Err("Teste interrompido".into()))?;
    }
    Ok(())
}

#[cfg(test)]
mod appearance_tests {
    use super::*;
    #[test]
    fn parses_menu_rgb_and_rgba_without_reinterpreting_alpha() {
        assert_eq!(
            menu_color("#11223380"),
            slint::Color::from_argb_u8(128, 17, 34, 51)
        );
        assert_eq!(menu_color("#112233"), slint::Color::from_rgb_u8(17, 34, 51));
    }
}
