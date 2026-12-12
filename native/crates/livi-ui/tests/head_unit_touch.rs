// SPDX-FileCopyrightText: 2026 LIVI contributors
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

//! Exercise hit testing on the real Slint component at its preferred 1280 × 720 size.
//! Use one process-local platform and virtual time so no desktop or device is needed.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use livi_ui::{
    AppWindow, Page, PhoneState, RowData, RowKind, SettingsState, TabData, Theme, TouchPhase,
};
use slint::platform::software_renderer::MinimalSoftwareWindow;
use slint::platform::{
    self, Platform, PlatformError, PointerEventButton, WindowAdapter, WindowEvent,
};
use slint::{ComponentHandle, LogicalPosition, ModelRc, PhysicalSize, Rgb8Pixel};

#[derive(Clone)]
struct Display {
    window: Rc<MinimalSoftwareWindow>,
    clock: Rc<Cell<Duration>>,
}

impl Platform for Display {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.window.clone())
    }

    fn duration_since_start(&self) -> Duration {
        self.clock.get()
    }
}

impl Display {
    fn advance(&self, ms: u64) {
        self.clock.set(self.clock.get() + Duration::from_millis(ms));
        platform::update_timers_and_animations();
    }

    fn draw(&self) {
        self.advance(16);
        self.window.draw_if_needed(|renderer| {
            renderer.render(&mut vec![Rgb8Pixel::default(); 1280 * 720], 1280);
        });
    }

    fn down(&self, x: f32, y: f32) {
        self.window.dispatch_event(WindowEvent::PointerPressed {
            position: LogicalPosition::new(x, y),
            button: PointerEventButton::Left,
        });
    }

    fn drag(&self, x: f32, y: f32) {
        self.advance(16);
        self.window.dispatch_event(WindowEvent::PointerMoved {
            position: LogicalPosition::new(x, y),
        });
    }

    fn up(&self, x: f32, y: f32) {
        self.window.dispatch_event(WindowEvent::PointerReleased {
            position: LogicalPosition::new(x, y),
            button: PointerEventButton::Left,
        });
        self.advance(16);
    }

    fn tap(&self, x: f32, y: f32) {
        self.down(x, y);
        self.up(x, y);
    }
}

fn media(ui: &AppWindow, display: &Display) {
    let plays = Rc::new(Cell::new(0));
    let seeks = Rc::new(RefCell::new(Vec::new()));
    let count = plays.clone();
    ui.on_play_pause(move || count.set(count.get() + 1));
    let log = seeks.clone();
    ui.on_seek(move |fraction| log.borrow_mut().push(fraction));
    ui.set_total_ms(180_000.);
    ui.set_can_seek(true);
    display.draw();

    display.tap(830., 575.);
    assert_eq!(plays.get(), 1);
    display.down(670., 440.);
    display.drag(830., 440.);
    assert!(seeks.borrow().is_empty(), "preview must not seek");
    display.up(830., 440.);
    assert_eq!(seeks.borrow().len(), 1);
    assert!((seeks.borrow()[0] - 0.5).abs() < 0.025);

    ui.set_total_ms(0.);
    display.draw();
    display.tap(830., 440.);
    assert_eq!(seeks.borrow().len(), 1, "cannot seek a live stream");
    display.tap(830., 575.);
    assert_eq!(plays.get(), 2, "play should stay put without a duration");
}

fn settings(ui: &AppWindow, display: &Display) {
    let state = ui.global::<SettingsState>();
    state.set_can_back(true);
    state.set_title("Appearance".into());
    let rows: Vec<_> = (0..18)
        .map(|i| RowData {
            node: i,
            label: format!("Setting {i}").into(),
            enabled: true,
            kind: if i == 2 {
                RowKind::Slider
            } else {
                RowKind::Toggle
            },
            ..Default::default()
        })
        .collect();
    state.set_rows(ModelRc::from(rows.as_slice()));
    let toggles = Rc::new(RefCell::new(Vec::new()));
    let log = toggles.clone();
    state.on_toggle(move |row| log.borrow_mut().push(row));
    let changes = Rc::new(RefCell::new(Vec::new()));
    let log = changes.clone();
    state.on_slide(move |node, _| log.borrow_mut().push((node, false)));
    let log = changes.clone();
    state.on_slide_done(move |node, _| log.borrow_mut().push((node, true)));
    let backs = Rc::new(Cell::new(0));
    let count = backs.clone();
    state.on_back(move || count.set(count.get() + 1));

    display.tap(1200., 494.);
    assert_eq!(ui.get_page(), Page::Settings);
    display.draw();
    display.tap(150., 149.); // Label and visual switch each fire once.
    display.tap(1015., 149.);
    assert_eq!(*toggles.borrow(), [0, 0]);

    display.down(825., 289.);
    display.advance(120); // Let Flickable forward the press to its child.
    assert!(changes.borrow().is_empty());
    display.up(825., 289.);
    assert_eq!(*changes.borrow(), [(2, true)]);

    changes.borrow_mut().clear();
    display.down(825., 289.);
    display.advance(120);
    display.drag(950., 289.);
    assert_eq!(*changes.borrow(), [(2, false)]);
    display.up(950., 289.);
    assert_eq!(*changes.borrow(), [(2, false), (2, true)]);

    changes.borrow_mut().clear();
    display.down(825., 289.);
    display.advance(120);
    display.drag(825., 240.);
    display.drag(825., 118.);
    display.up(825., 118.);
    display.advance(2000);
    display.draw();
    assert!(
        changes.borrow().is_empty(),
        "a vertical swipe changed a setting"
    );
    assert_eq!(*toggles.borrow(), [0, 0]);
    // The original second-row position must now hit a later row.
    display.tap(150., 219.);
    assert!(
        toggles.borrow().last().is_some_and(|row| *row > 2),
        "the list did not scroll"
    );
    display.tap(83., 60.);
    assert_eq!(backs.get(), 1, "Back must remain pinned after scrolling");
}

fn projection(ui: &AppWindow, display: &Display) {
    let touches = Rc::new(RefCell::new(Vec::new()));
    let log = touches.clone();
    ui.on_touch(move |phase, x, y| log.borrow_mut().push((phase, x, y)));
    ui.set_right_hand(false);
    display.draw();
    display.tap(78., 270.);
    assert_eq!(ui.get_page(), Page::Projection);
    display.draw();
    display.tap(640., 360.);
    assert!(touches.borrow().is_empty(), "idle screen forwarded input");

    ui.set_phone(PhoneState::Streaming);
    display.draw();
    // The former left rail is now part of the full-width phone surface.
    display.down(80., 360.);
    display.drag(640., 360.);
    display.up(960., 540.);
    assert_eq!(ui.get_page(), Page::Projection);
    assert_eq!(
        *touches.borrow(),
        [
            (TouchPhase::Down, 0.0625, 0.5),
            (TouchPhase::Move, 0.5, 0.5),
            (TouchPhase::Up, 0.75, 0.75),
        ]
    );
}

#[test]
fn head_unit_touch_routing() {
    let display = Display {
        window: MinimalSoftwareWindow::new(Default::default()),
        clock: Rc::new(Cell::new(Duration::ZERO)),
    };
    platform::set_platform(Box::new(display.clone())).unwrap();
    let ui = AppWindow::new().unwrap();
    ui.global::<Theme>().set_reduced_motion(true);
    ui.set_right_hand(true);
    ui.set_page(Page::Media);
    let tabs = [Page::Projection, Page::Media, Page::Settings].map(|page| TabData {
        page,
        ..Default::default()
    });
    ui.set_tabs(ModelRc::from(tabs.as_slice()));
    ui.show().unwrap();
    display.window.set_size(PhysicalSize::new(1280, 720));
    media(&ui, &display);
    settings(&ui, &display);
    projection(&ui, &display);
    ui.hide().unwrap();
}
