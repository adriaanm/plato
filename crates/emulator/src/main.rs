use std::mem;
use std::thread;
use std::fs::File;
use std::sync::mpsc;
use std::collections::VecDeque;
use std::path::Path;
use std::time::Duration;
use plato_core::anyhow::{Error, Context as ResultExt};
use plato_core::chrono::Local;
use sdl2::event::Event as SdlEvent;
use sdl2::keyboard::{Scancode, Keycode, Mod};
use sdl2::render::{WindowCanvas, BlendMode};
use sdl2::pixels::{Color as SdlColor, PixelFormatEnum};
use sdl2::mouse::{MouseButton, MouseState};
use sdl2::rect::Point as SdlPoint;
use sdl2::rect::Rect as SdlRect;
use plato_core::framebuffer::{Framebuffer, UpdateMode};
use plato_core::input::{DeviceEvent, FingerStatus, ButtonCode, ButtonStatus};
use plato_core::document::sys_info_as_html;
use plato_core::view::{View, Event, ViewId, EntryId, AppCmd, EntryKind};
use plato_core::view::{process_render_queue, wait_for_all, handle_event, RenderQueue, RenderData};
use plato_core::view::home::Home;
use plato_core::view::reader::Reader;
use plato_core::view::notification::Notification;
use plato_core::view::dialog::Dialog;
use plato_core::view::frontlight::FrontlightWindow;
use plato_core::view::menu::{Menu, MenuKind};
use plato_core::view::intermission::Intermission;
use plato_core::view::dictionary::Dictionary;
use std::sync::Arc;
use plato_core::view::news::News;
use plato_net::client::NetClient;
use plato_core::view::calculator::Calculator;
use plato_core::view::sketch::Sketch;
use plato_core::view::touch_events::TouchEvents;
use plato_core::view::rotation_values::RotationValues;
use plato_core::view::common::{locate, locate_by_id, transfer_notifications, overlapping_rectangle};
use plato_core::view::common::{toggle_input_history_menu, toggle_keyboard_layout_menu};
use plato_core::helpers::{load_toml, save_toml};
use plato_core::settings::{Settings, SETTINGS_PATH, IntermKind};
use plato_core::geom::{Rectangle, Axis};
use plato_core::color::Color;
use plato_core::gesture::{GestureEvent, gesture_events};
use plato_core::fifo::{fifo_path, spawn_fifo_listener};
use plato_core::device::CURRENT_DEVICE;
use plato_core::battery::{Battery, FakeBattery};
use plato_core::frontlight::{Frontlight, LightLevels};
use plato_core::lightsensor::LightSensor;
use plato_core::library::Library;
use plato_core::font::Fonts;
use plato_core::context::Context;
use plato_core::pt;
use plato_core::png;

pub const APP_NAME: &str = "Plato";
const DEFAULT_ROTATION: i8 = 1;

const CLOCK_REFRESH_INTERVAL: Duration = Duration::from_secs(60);

pub fn build_context(fb: Box<dyn Framebuffer>) -> Result<Context, Error> {
    let settings = load_toml::<Settings, _>(SETTINGS_PATH)?;
    let library_settings = &settings.libraries[settings.selected_library];
    let library = Library::new(&library_settings.path, library_settings.mode)?;

    let battery = Box::new(FakeBattery::new()) as Box<dyn Battery>;
    let frontlight = Box::new(LightLevels::default()) as Box<dyn Frontlight>;
    let lightsensor = Box::new(0u16) as Box<dyn LightSensor>;
    let fonts = Fonts::load()?;

    Ok(Context::new(fb, None, library, settings,
                    fonts, battery, frontlight, lightsensor))
}

#[inline]
fn seconds(timestamp: u32) -> f64 {
    timestamp as f64 / 1000.0
}

/// How far the second finger lands from the first, in pixels, and the x below
/// which it goes to the right instead of the left -- so it stays on screen at
/// either edge.
const SECOND_FINGER_OFFSET: i32 = 120;

/// The right mouse button is a **second finger**, not a second button.
///
/// A mouse has one pointer and the panel has ten, so every multi-touch gesture
/// -- the news view opens its font size menu on a two-finger tap -- would
/// otherwise be testable only on the device, which is exactly what this
/// emulator exists to avoid. Right-press puts two fingers down and right-release
/// lifts both, which the gesture recogniser reads as one `MultiTap`.
#[inline]
pub fn device_events(event: SdlEvent) -> Vec<DeviceEvent> {
    let finger = |id, status, position, timestamp| {
        DeviceEvent::Finger { id, status, position, time: seconds(timestamp) }
    };
    let pair = |status, x: i32, y, timestamp| {
        let dx = if x > SECOND_FINGER_OFFSET + 40 { -SECOND_FINGER_OFFSET }
                 else { SECOND_FINGER_OFFSET };
        vec![finger(0, status, pt!(x, y), timestamp),
             finger(1, status, pt!(x + dx, y), timestamp)]
    };

    match event {
        SdlEvent::MouseButtonDown { timestamp, x, y, mouse_btn: MouseButton::Right, .. } =>
            pair(FingerStatus::Down, x, y, timestamp),
        SdlEvent::MouseButtonUp { timestamp, x, y, mouse_btn: MouseButton::Right, .. } =>
            pair(FingerStatus::Up, x, y, timestamp),
        SdlEvent::MouseButtonDown { timestamp, x, y, .. } =>
            vec![finger(0, FingerStatus::Down, pt!(x, y), timestamp)],
        SdlEvent::MouseButtonUp { timestamp, x, y, .. } =>
            vec![finger(0, FingerStatus::Up, pt!(x, y), timestamp)],
        // Motion stays one finger: dragging two of them is a pinch or a
        // multi-swipe, and neither has a sensible mouse spelling.
        SdlEvent::MouseMotion { timestamp, x, y, .. } =>
            vec![finger(0, FingerStatus::Motion, pt!(x, y), timestamp)],
        _ => Vec::new(),
    }
}

fn code_from_key(key: Scancode) -> Option<ButtonCode> {
    match key {
        Scancode::B => Some(ButtonCode::Backward),
        Scancode::F => Some(ButtonCode::Forward),
        Scancode::P => Some(ButtonCode::Power),
        Scancode::L => Some(ButtonCode::Light),
        Scancode::H => Some(ButtonCode::Home),
        Scancode::E => Some(ButtonCode::Erase),
        Scancode::G => Some(ButtonCode::Highlight),
        _ => None,
    }
}

struct FBCanvas(WindowCanvas);

impl Framebuffer for FBCanvas {
    fn set_pixel(&mut self, x: u32, y: u32, color: Color) {
        let [red, green, blue] = color.rgb();
        self.0.set_draw_color(SdlColor::RGB(red, green, blue));
        self.0.draw_point(SdlPoint::new(x as i32, y as i32)).unwrap();
    }

    fn set_blended_pixel(&mut self, x: u32, y: u32, color: Color, alpha: f32) {
        let [red, green, blue] = color.rgb();
        self.0.set_draw_color(SdlColor::RGBA(red, green, blue, (alpha * 255.0) as u8));
        self.0.draw_point(SdlPoint::new(x as i32, y as i32)).unwrap();
    }

    fn invert_region(&mut self, rect: &Rectangle) {
        let width = rect.width();
        let s_rect = Some(SdlRect::new(rect.min.x, rect.min.y,
                                       width, rect.height()));
        if let Ok(data) = self.0.read_pixels(s_rect, PixelFormatEnum::RGB24) {
            for y in rect.min.y..rect.max.y {
                let v = (y - rect.min.y) as u32;
                for x in rect.min.x..rect.max.x {
                    let u = (x - rect.min.x) as u32;
                    let addr = 3 * (v * width + u);
                    let red = data[addr as usize];
                    let green = data[(addr+1) as usize];
                    let blue = data[(addr+2) as usize];
                    let mut color = Color::Rgb(red, green, blue);
                    color.invert();
                    self.set_pixel(x as u32, y as u32, color);
                }
            }
        }
    }

    fn shift_region(&mut self, rect: &Rectangle, drift: u8) {
        let width = rect.width();
        let s_rect = Some(SdlRect::new(rect.min.x, rect.min.y,
                                       width, rect.height()));
        if let Ok(data) = self.0.read_pixels(s_rect, PixelFormatEnum::RGB24) {
            for y in rect.min.y..rect.max.y {
                let v = (y - rect.min.y) as u32;
                for x in rect.min.x..rect.max.x {
                    let u = (x - rect.min.x) as u32;
                    let addr = 3 * (v * width + u);
                    let red = data[addr as usize];
                    let green = data[(addr+1) as usize];
                    let blue = data[(addr+2) as usize];
                    let mut color = Color::Rgb(red, green, blue);
                    color.shift(drift);
                    self.set_pixel(x as u32, y as u32, color);
                }
            }
        }
    }

    fn update(&mut self, _rect: &Rectangle, _mode: UpdateMode) -> Result<u32, Error> {
        self.0.present();
        Ok(Local::now().timestamp_subsec_millis())
    }

    fn wait(&self, _tok: u32) -> Result<i32, Error> {
        Ok(1)
    }

    fn save(&self, path: &str) -> Result<(), Error> {
        let (width, height) = self.dims();
        let file = File::create(path).with_context(|| format!("can't create output file {}", path))?;
        let mut encoder = png::Encoder::new(file, width, height);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_color(png::ColorType::Rgb);
        let mut writer = encoder.write_header().with_context(|| format!("can't write PNG header for {}", path))?;
        let data = self.0.read_pixels(self.0.viewport(), PixelFormatEnum::RGB24).unwrap_or_default();
        writer.write_image_data(&data).with_context(|| format!("can't write PNG data to {}", path))?;
        Ok(())
    }

    fn rotation(&self) -> i8 {
        DEFAULT_ROTATION
    }

    fn set_rotation(&mut self, n: i8) -> Result<(u32, u32), Error> {
        let (mut width, mut height) = self.dims();
        if (width < height && n % 2 == 0) || (width > height && n % 2 == 1) {
            mem::swap(&mut width, &mut height);
        }
        self.0.window_mut().set_size(width, height).ok();
        Ok((width, height))
    }

    fn set_monochrome(&mut self, _enable: bool) {
    }

    fn set_dithered(&mut self, _enable: bool) {
    }

    fn set_inverted(&mut self, _enable: bool) {
    }

    fn monochrome(&self) -> bool {
        false
    }

    fn dithered(&self) -> bool {
        false
    }

    fn inverted(&self) -> bool {
        false
    }

    fn width(&self) -> u32 {
        self.0.window().size().0
    }

    fn height(&self) -> u32 {
        self.0.window().size().1
    }
}

fn main() -> Result<(), Error> {
    let sdl_context = sdl2::init().unwrap();
    let video_subsystem = sdl_context.video().unwrap();
    let (width, height) = CURRENT_DEVICE.dims;
    let window = video_subsystem
                 .window("Plato Emulator", width, height)
                 .position_centered()
                 .build()
                 .unwrap();

    let mut fb = window.into_canvas().software().build().unwrap();
    fb.set_blend_mode(BlendMode::Blend);

    let mut context = build_context(Box::new(FBCanvas(fb)))?;

    if context.settings.import.startup_trigger {
        context.batch_import();
    }

    context.load_dictionaries();
    context.load_keyboard_layouts();

    let (tx, rx) = mpsc::channel();
    let (ty, ry) = mpsc::channel();
    let touch_screen = gesture_events(ry);

    let tx2 = tx.clone();
    thread::spawn(move || {
        while let Ok(evt) = touch_screen.recv() {
            tx2.send(evt).ok();
        }
    });

    let tx3 = tx.clone();
    thread::spawn(move || {
        loop {
            thread::sleep(CLOCK_REFRESH_INTERVAL);
            tx3.send(Event::ClockTick).ok();
        }
    });

    spawn_fifo_listener(fifo_path(), tx.clone());

    let mut history: Vec<Box<dyn View>> = Vec::new();
    let mut rq = RenderQueue::new();
    let mut view: Box<dyn View> = Box::new(Home::new(context.fb.rect(), &tx,
                                                     &mut rq, &mut context)?);

    let mut updating = Vec::new();

    // The app measures the link at startup, because a session that begins with
    // the radio already up sees no transition and would leave `online` false
    // forever. Here there is no link to measure, so the setting is the answer.
    if context.settings.wifi {
        tx.send(Event::Device(DeviceEvent::NetUp)).ok();
    }

    if context.settings.frontlight {
        let levels = context.settings.frontlight_levels;
        context.frontlight.set_intensity(levels.intensity);
        context.frontlight.set_warmth(levels.warmth);
    } else {
        context.frontlight.set_warmth(0.0);
        context.frontlight.set_intensity(0.0);
    }

    // "on a Kobo Kindle Paperwhite 2" was what this printed before: the model
    // Display string already says Kindle, so only prefix Kobo hardware.
    println!("{} is running on a {}{}.", APP_NAME,
             if CURRENT_DEVICE.is_kindle() { "" } else { "Kobo " },
             CURRENT_DEVICE.model);
    println!("The framebuffer resolution is {} by {}.", context.fb.rect().width(),
                                                        context.fb.rect().height());

    let mut bus = VecDeque::with_capacity(4);

    'outer: loop {
        let mut event_pump = sdl_context.event_pump().unwrap();
        while let Some(sdl_evt) = event_pump.poll_event() {
            match sdl_evt {
                SdlEvent::Quit { .. } |
                SdlEvent::KeyDown { keycode: Some(Keycode::Escape), keymod: Mod::NOMOD, .. } => {
                    view.handle_event(&Event::Back, &tx, &mut VecDeque::new(), &mut RenderQueue::new(), &mut context);
                    while let Some(mut view) = history.pop() {
                        view.handle_event(&Event::Back, &tx, &mut VecDeque::new(), &mut RenderQueue::new(), &mut context);
                    }
                    break 'outer;
                },
                SdlEvent::KeyUp { scancode: Some(scancode), keymod: Mod::NOMOD, timestamp, .. } => {
                    if let Some(code) = code_from_key(scancode) {
                        ty.send(DeviceEvent::Button {
                            time: seconds(timestamp),
                            code,
                            status: ButtonStatus::Released,
                        }).ok();
                    }
                },
                SdlEvent::KeyDown { scancode: Some(scancode), keymod, timestamp, repeat, .. } => {
                    match keymod {
                        Mod::NOMOD => {
                            match scancode {
                                Scancode::LeftBracket => {
                                    let rot = (3 + context.display.rotation) % 4;
                                    ty.send(DeviceEvent::RotateScreen(rot)).ok();
                                },
                                Scancode::RightBracket => {
                                    let rot = (5 + context.display.rotation) % 4;
                                    ty.send(DeviceEvent::RotateScreen(rot)).ok();
                                },
                                Scancode::S => {
                                    tx.send(Event::Select(EntryId::TakeScreenshot)).ok();
                                },
                                Scancode::B | Scancode::F | Scancode::P | Scancode::L | Scancode::H |
                                    Scancode::E | Scancode::G => {
                                    if let Some(code) = code_from_key(scancode) {
                                        let status = if repeat {
                                            ButtonStatus::Repeated
                                        } else {
                                            ButtonStatus::Pressed
                                        };
                                        ty.send(DeviceEvent::Button {
                                            time: seconds(timestamp),
                                            code,
                                            status,
                                        }).ok();
                                    }
                                },
                                Scancode::I | Scancode::O => {
                                    let mouse_state = MouseState::new(&event_pump);
                                    let x = mouse_state.x() as i32;
                                    let y = mouse_state.y() as i32;
                                    let center = pt!(x, y);
                                    if scancode == Scancode::I {
                                        tx.send(Event::Gesture(GestureEvent::Spread { center,
                                                                                      factor: 2.0,
                                                                                      axis: Axis::Diagonal })).ok();
                                    } else {
                                        tx.send(Event::Gesture(GestureEvent::Pinch { center,
                                                                                     factor: 0.5,
                                                                                     axis: Axis::Diagonal })).ok();
                                    }
                                },
                                _ => (),
                            }
                        },
                        Mod::LSHIFTMOD | Mod::RSHIFTMOD => {
                            match scancode {
                                Scancode::S | Scancode::P | Scancode::C => {
                                    if let Some(index) = locate::<Intermission>(view.as_ref()) {
                                        let rect = *view.child(index).rect();
                                        view.children_mut().remove(index);
                                        rq.add(RenderData::expose(rect, UpdateMode::Full));
                                    } else {
                                        view.handle_event(&Event::Suspend, &tx, &mut VecDeque::new(), &mut RenderQueue::new(), &mut context);
                                        let kind = match scancode {
                                            Scancode::S => IntermKind::Suspend,
                                            Scancode::P => IntermKind::PowerOff,
                                            Scancode::C => IntermKind::Share,
                                            _ => unreachable!(),
                                        };
                                        let interm = Intermission::new(context.fb.rect(), kind, &context);
                                        rq.add(RenderData::new(interm.id(), *interm.rect(), UpdateMode::Full));
                                        view.children_mut().push(Box::new(interm) as Box<dyn View>);
                                    }
                                },
                                _ => (),
                            }
                        },
                        _ => (),
                    }
                },
                _ => {
                    for dev_evt in device_events(sdl_evt) {
                        ty.send(dev_evt).ok();
                    }
                },
            }
        }

        while let Ok(evt) = rx.recv_timeout(Duration::from_millis(20)) {
            match evt {
                Event::Open(info) => {
                    let rotation = context.display.rotation;
                    if let Some(n) = info.reader.as_ref()
                                         .and_then(|r| r.rotation.map(|n| CURRENT_DEVICE.from_canonical(n))) {
                        if n != rotation {
                            if let Ok(dims) = context.fb.set_rotation(n) {
                                context.display.rotation = n;
                                context.display.dims = dims;
                            }
                        }
                    }
                    let path = info.file.path.clone();
                    if let Some(r) = Reader::new(context.fb.rect(), *info, &tx, &mut context) {
                        let mut next_view = Box::new(r) as Box<dyn View>;
                        transfer_notifications(view.as_mut(), next_view.as_mut(), &mut rq, &mut context);
                        history.push(view as Box<dyn View>);
                        view = next_view;
                    } else {
                        if context.display.rotation != rotation {
                            if let Ok(dims) = context.fb.set_rotation(rotation) {
                                context.display.rotation = rotation;
                                context.display.dims = dims;
                            }
                        }
                        handle_event(view.as_mut(), &Event::Invalid(path), &tx, &mut bus, &mut rq, &mut context);
                    }
                },
                Event::ImportLibrary => {
                    // The FIFO's `import`: the same sequence as the USB unshare.
                    context.library.reload();
                    context.batch_import();
                    view.handle_event(&Event::Reseed, &tx, &mut bus, &mut rq, &mut context);
                    tx.send(Event::Notify("Library imported.".to_string())).ok();
                },
                Event::OpenByPath(ref path) => {
                    // The FIFO's `open`: it implies import -- a file pushed a
                    // moment ago has no library entry to look up yet.
                    context.library.reload();
                    context.batch_import();
                    view.handle_event(&Event::Reseed, &tx, &mut bus, &mut rq, &mut context);
                    let relat = path.strip_prefix(&context.library.home).unwrap_or(path);
                    if let Some(info) = context.library.info_by_path(relat) {
                        if view.is::<Reader>() {
                            // Close the current document the way EntryId::Quit
                            // does: hand the reader a Back so its quit() saves
                            // the position, then let the Back arm pop it off
                            // history. Event::Open alone would stack reader on
                            // reader.
                            view.handle_event(&Event::Back, &tx, &mut bus, &mut rq, &mut context);
                            tx.send(Event::Back).ok();
                        }
                        tx.send(Event::Notify(format!("{} added.", info.title()))).ok();
                        tx.send(Event::Open(Box::new(info))).ok();
                    } else {
                        tx.send(Event::Notify(format!("Can't find {}.", path.display()))).ok();
                    }
                },
                Event::OpenUrl { ref url, stamp } => {
                    // The FIFO's `open-url`: same arrival contract as a pushed
                    // document -- it interrupts and opens -- and the stamp asks
                    // the News view to keep the article. See app.rs.
                    if view.is::<News>() {
                        view.handle_event(&evt, &tx, &mut bus, &mut rq, &mut context);
                    } else {
                        view.children_mut().retain(|child| !child.is::<Menu>());
                        let news = News::new_at_article(context.fb.rect(), url.clone(), stamp,
                                                        Arc::new(NetClient::new()),
                                                        Arc::new(plato_article::client::Readability),
                                                        &tx, &mut rq, &mut context);
                        let mut next_view = Box::new(news) as Box<dyn View>;
                        transfer_notifications(view.as_mut(), next_view.as_mut(), &mut rq, &mut context);
                        history.push(view as Box<dyn View>);
                        view = next_view;
                    }
                },
                Event::ArticleSaved(ref path) => {
                    // The pushed article landed in `inbox/`. See app.rs.
                    context.library.reload();
                    context.batch_import();
                    view.handle_event(&Event::Reseed, &tx, &mut bus, &mut rq, &mut context);
                    let name = path.file_name().map(|name| name.to_string_lossy().into_owned())
                                   .unwrap_or_default();
                    tx.send(Event::Notify(format!("Kept in inbox as {}.", name))).ok();
                },
                Event::OpenHtml(ref html, ref link_uri) => {
                    view.children_mut().retain(|child| !child.is::<Menu>());
                    let r = Reader::from_html(context.fb.rect(), html, link_uri.as_deref(), &tx, &mut context);
                    let mut next_view = Box::new(r) as Box<dyn View>;
                    transfer_notifications(view.as_mut(), next_view.as_mut(), &mut rq, &mut context);
                    history.push(view as Box<dyn View>);
                    view = next_view;
                },
                Event::Select(EntryId::Launch(app_cmd)) => {
                    view.children_mut().retain(|child| !child.is::<Menu>());
                    // Same contract as the device binary: an app that cannot
                    // start is a notification, not an exit.
                    let next_view: Option<Box<dyn View>> = match app_cmd {
                        AppCmd::Sketch => {
                            Some(Box::new(Sketch::new(context.fb.rect(), &mut rq, &mut context)) as Box<dyn View>)
                        },
                        AppCmd::Calculator => {
                            match Calculator::new(context.fb.rect(), &tx, &mut rq, &mut context) {
                                Ok(calculator) => Some(Box::new(calculator) as Box<dyn View>),
                                Err(e) => {
                                    eprintln!("Can't launch the calculator: {:#}.", e);
                                    tx.send(Event::Notify("Can't launch the calculator.".to_string())).ok();
                                    None
                                },
                            }
                        },
                        AppCmd::Dictionary { ref query, ref language } => {
                            Some(Box::new(Dictionary::new(context.fb.rect(), query, language, &tx, &mut rq, &mut context)) as Box<dyn View>)
                        },
                        AppCmd::News => Some(Box::new(News::new(context.fb.rect(),
                                                                Arc::new(NetClient::new()),
                                                                Arc::new(plato_article::client::Readability),
                                                                &tx, &mut rq, &mut context)) as Box<dyn View>),
                        AppCmd::TouchEvents => {
                            Some(Box::new(TouchEvents::new(context.fb.rect(), &mut rq, &mut context)) as Box<dyn View>)
                        },
                        AppCmd::RotationValues => {
                            Some(Box::new(RotationValues::new(context.fb.rect(), &mut rq, &mut context)) as Box<dyn View>)
                        },
                        // Opens no view; Home owns the fetcher.  See app.rs.
                        AppCmd::Sync => {
                            if view.is::<Home>() {
                                view.handle_event(&Event::Select(EntryId::Launch(AppCmd::Sync)),
                                                  &tx, &mut bus, &mut rq, &mut context);
                            } else {
                                tx.send(Event::Notify("Sync from the Home view.".to_string())).ok();
                            }
                            None
                        },
                        // The pairing window needs wlan0, iptables and the
                        // device's ssh key files; there is nothing to pair with
                        // here.
                        AppCmd::PairMac => {
                            tx.send(Event::Notify("Pairing runs on the device.".to_string())).ok();
                            None
                        },
                    };
                    if let Some(mut next_view) = next_view {
                        transfer_notifications(view.as_mut(), next_view.as_mut(), &mut rq, &mut context);
                        history.push(view as Box<dyn View>);
                        view = next_view;
                    }
                },
                Event::Back => {
                    if let Some(v) = history.pop() {
                        view = v;
                        if view.is::<Home>() {
                            if context.display.rotation % 2 != 1 {
                                if let Ok(dims) = context.fb.set_rotation(DEFAULT_ROTATION) {
                                    context.display.rotation = DEFAULT_ROTATION;
                                    context.display.dims = dims;
                                }
                            }
                        }
                        view.handle_event(&Event::Reseed, &tx, &mut bus, &mut rq, &mut context);
                    }
                },
                Event::TogglePresetMenu(rect, index) => {
                    if let Some(index) = locate_by_id(view.as_ref(), ViewId::PresetMenu) {
                        let rect = *view.child(index).rect();
                        view.children_mut().remove(index);
                        rq.add(RenderData::expose(rect, UpdateMode::Gui));
                    } else {
                        let preset_menu = Menu::new(rect, ViewId::PresetMenu, MenuKind::Contextual,
                                                    vec![EntryKind::Command("Remove".to_string(),
                                                                            EntryId::RemovePreset(index))],
                                                    &mut context);
                        rq.add(RenderData::new(preset_menu.id(), *preset_menu.rect(), UpdateMode::Gui));
                        view.children_mut().push(Box::new(preset_menu) as Box<dyn View>);
                    }
                },
                Event::Show(ViewId::Frontlight) => {
                    if !context.settings.frontlight {
                        context.set_frontlight(true);
                        view.handle_event(&Event::ToggleFrontlight, &tx, &mut bus, &mut rq, &mut context);
                    }
                    let flw = FrontlightWindow::new(&mut context);
                    rq.add(RenderData::new(flw.id(), *flw.rect(), UpdateMode::Gui));
                    view.children_mut().push(Box::new(flw) as Box<dyn View>);
                },
                Event::ToggleFrontlight => {
                    context.set_frontlight(!context.settings.frontlight);
                    view.handle_event(&Event::ToggleFrontlight, &tx, &mut bus, &mut rq, &mut context);
                },
                Event::ToggleInputHistoryMenu(id, rect) => {
                    toggle_input_history_menu(view.as_mut(), id, rect, None, &mut rq, &mut context);
                },
                Event::ToggleNear(ViewId::KeyboardLayoutMenu, rect) => {
                    toggle_keyboard_layout_menu(view.as_mut(), rect, None, &mut rq, &mut context);
                },
                Event::Close(ViewId::Frontlight) => {
                    if let Some(index) = locate::<FrontlightWindow>(view.as_ref()) {
                        let rect = *view.child(index).rect();
                        view.children_mut().remove(index);
                        rq.add(RenderData::expose(rect, UpdateMode::Gui));
                    }
                },
                Event::Close(id) => {
                    if let Some(index) = locate_by_id(view.as_ref(), id) {
                        let rect = overlapping_rectangle(view.child(index));
                        rq.add(RenderData::expose(rect, UpdateMode::Gui));
                        view.children_mut().remove(index);
                    }
                },
                Event::Select(EntryId::About) => {
                    let dialog = Dialog::new(ViewId::AboutDialog,
                                             None,
                                             format!("Plato {}", env!("CARGO_PKG_VERSION")),
                                             &mut context);
                    rq.add(RenderData::new(dialog.id(), *dialog.rect(), UpdateMode::Gui));
                    view.children_mut().push(Box::new(dialog) as Box<dyn View>);
                },
                Event::Select(EntryId::SystemInfo) => {
                    view.children_mut().retain(|child| !child.is::<Menu>());
                    let html = sys_info_as_html();
                    let r = Reader::from_html(context.fb.rect(), &html, None, &tx, &mut context);
                    let mut next_view = Box::new(r) as Box<dyn View>;
                    transfer_notifications(view.as_mut(), next_view.as_mut(), &mut rq, &mut context);
                    history.push(view as Box<dyn View>);
                    view = next_view;
                },
                Event::Select(EntryId::Rotate(n)) if n != context.display.rotation && view.might_rotate() => {
                    wait_for_all(&mut updating, &mut context);
                    if let Ok(dims) = context.fb.set_rotation(n) {
                        context.display.rotation = n;
                        let fb_rect = Rectangle::from(dims);
                        if context.display.dims != dims {
                            context.display.dims = dims;
                            view.resize(fb_rect, &tx, &mut rq, &mut context);
                        }
                    }
                },
                Event::Select(EntryId::SetButtonScheme(button_scheme)) => {
                    context.settings.button_scheme = button_scheme;
                },
                Event::Select(EntryId::ToggleInverted) => {
                    context.fb.toggle_inverted();
                    rq.add(RenderData::new(view.id(), context.fb.rect(), UpdateMode::Gui));
                },
                Event::Select(EntryId::TakeScreenshot) => {
                    let name = Local::now().format("screenshot-%Y%m%d_%H%M%S.png");
                    let msg = match context.fb.save(&name.to_string()) {
                        Err(e) => format!("Couldn't take screenshot: {}).", e),
                        Ok(_) => format!("Saved {}.", name),
                    };
                    let notif = Notification::new(msg, &tx, &mut rq, &mut context);
                    view.children_mut().push(Box::new(notif) as Box<dyn View>);
                },
                Event::Notify(msg) => {
                    let notif = Notification::new(msg, &tx, &mut rq, &mut context);
                    view.children_mut().push(Box::new(notif) as Box<dyn View>);
                },
                // The app sets `online` here and hands the event to whatever is
                // on top; without both, a view that waits for the network --
                // News, which defers its first request when the radio is off --
                // waits forever in the emulator and only there.
                Event::Device(DeviceEvent::NetUp) => {
                    context.online = true;
                    view.handle_event(&evt, &tx, &mut bus, &mut rq, &mut context);
                    if let Some(home) = history.get_mut(0).filter(|view| view.is::<Home>()) {
                        let (tx, _rx) = mpsc::channel();
                        home.handle_event(&evt, &tx, &mut VecDeque::new(), &mut RenderQueue::new(), &mut context);
                    }
                },
                Event::CheckFetcher(..) |
                Event::FetcherAddDocument(..) |
                Event::FetcherRemoveDocument(..) |
                Event::FetcherSearch { .. } if !view.is::<Home>() => {
                    if let Some(home) = history.get_mut(0).filter(|view| view.is::<Home>()) {
                        let (tx, _rx) = mpsc::channel();
                        home.handle_event(&evt, &tx, &mut VecDeque::new(), &mut RenderQueue::new(), &mut context);
                    }
                },
                // Same shape as the app's, so the top bar's WiFi indicator has
                // something to animate over here too: the simulated link takes
                // 2 s to come up, which is the typical real one.
                Event::Show(ViewId::WifiDialog) => {
                    let enable = !context.settings.wifi;
                    let text = if enable { "Turn WiFi on?" } else { "Turn WiFi off?" };
                    let dialog = Dialog::new(ViewId::WifiDialog,
                                             Some(Event::SetWifi(enable)),
                                             text.to_string(),
                                             &mut context);
                    rq.add(RenderData::new(dialog.id(), *dialog.rect(), UpdateMode::Gui));
                    view.children_mut().push(Box::new(dialog) as Box<dyn View>);
                },
                Event::SetWifi(enable) => {
                    if context.settings.wifi != enable {
                        context.settings.wifi = enable;
                        context.wifi_busy = true;
                        let tx2 = tx.clone();
                        thread::spawn(move || {
                            thread::sleep(Duration::from_secs(2));
                            if enable {
                                tx2.send(Event::Device(DeviceEvent::NetUp)).ok();
                            }
                            tx2.send(Event::WifiSettled).ok();
                        });
                        if !enable {
                            context.online = false;
                        }
                        tx.send(Event::WifiTick).ok();
                    }
                },
                Event::WifiSettled => {
                    context.wifi_busy = false;
                    tx.send(Event::WifiTick).ok();
                },
                Event::WifiTick => {
                    handle_event(view.as_mut(), &evt, &tx, &mut bus, &mut rq, &mut context);
                    if context.wifi_busy {
                        let tx2 = tx.clone();
                        thread::spawn(move || {
                            // Same cadence as the app's WIFI_SPIN_INTERVAL,
                            // whose value is chosen against the panel's fence
                            // threshold -- see the comment on it there.
                            thread::sleep(Duration::from_millis(400));
                            tx2.send(Event::WifiTick).ok();
                        });
                    }
                },
                Event::Device(DeviceEvent::RotateScreen(n)) => {
                    tx.send(Event::Select(EntryId::Rotate(n))).ok();
                },
                Event::Select(EntryId::Quit) => {
                    break 'outer;
                },
                _ => {
                    handle_event(view.as_mut(), &evt, &tx, &mut bus, &mut rq, &mut context);
                },
            }
        }

        process_render_queue(view.as_ref(), &mut rq, &mut context, &mut updating);

        while let Some(ce) = bus.pop_front() {
            tx.send(ce).ok();
        }
    }

    if !history.is_empty() {
        let (tx, _rx) = mpsc::channel();
        view.handle_event(&Event::Back, &tx, &mut VecDeque::new(), &mut RenderQueue::new(), &mut context);
        while let Some(mut view) = history.pop() {
            view.handle_event(&Event::Back, &tx, &mut VecDeque::new(), &mut RenderQueue::new(), &mut context);
        }
    }

    if context.settings.frontlight {
        context.settings.frontlight_levels = context.frontlight.levels();
    }

    context.library.flush();

    let path = Path::new(SETTINGS_PATH);
    save_toml(&context.settings, path).context("can't save settings")?;

    Ok(())
}
