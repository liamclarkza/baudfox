//! Draws screens to PNG files, without a window and without taking the keyboard from anyone.
//!
//! ```text
//! cargo run --example screens -- --out shots
//! cargo run --example screens -- gallery window --theme dark --scale 1 --out shots
//! cargo run --example screens -- gallery --size 900x600 --click flow-control --out shots
//! ```
//!
//! Screens are named in `baudfox_app::screens`; without a name, all are drawn. `--theme` is `light`, `dark` or `both`
//! and is both unless given; `--scale` is the display's, 2 unless given. `--click`, `--hover` and `--press` go to an
//! element by its id or its spoken name, or to the keyboard, before the picture is taken, in the order given.
//!
//! For the manual, `--label` puts a numbered frame around an element, counting up from 1, and `--crop` cuts the picture
//! to one. `--as` gives the file another name.
//!
//! The pixels are real: Metal on macOS, Vulkan on Linux, where a software driver such as lavapipe will do. gpui has
//! no renderer without a window on Windows.

fn main() {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if let Err(error) = screens::run(std::env::args().skip(1)) {
        eprintln!("{error}");
        std::process::exit(1);
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    println!("gpui cannot draw without a window on this system.");
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod screens {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

    use baudfox_app::icons::AppAssets;
    use baudfox_app::screens::{SCREENS, Screen};
    use baudfox_app::theme::{Appearance, set_appearance};
    use gpui_kit::platform::{current_headless_renderer, current_platform};
    use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
    use gpui_kit::{
        AnyView, AnyWindowHandle, AppContext as _, Bounds, Context, FontWeight, HeadlessAppContext, IntoElement,
        MouseButton, ParentElement as _, Pixels, Render, SharedString, Size, Styled as _, Window, div, point, px, rgb,
        size,
    };

    type Error = Box<dyn std::error::Error>;

    /// Around a cropped element, and between a label's frame and its element, in points.
    const MARGIN: f32 = 10.;
    const FRAME: f32 = 2.;
    /// Height of a label's number.
    const BADGE: Pixels = px(17.);

    enum Step {
        Click(SharedString),
        Hover(SharedString),
        Press(String),
    }

    struct Options {
        screens: Vec<&'static Screen>,
        themes: Vec<Appearance>,
        scale: f32,
        size: Option<Size<Pixels>>,
        steps: Vec<Step>,
        labels: Vec<SharedString>,
        crop: Option<SharedString>,
        name: Option<String>,
        out: PathBuf,
    }

    /// A screen with frames drawn over it.
    struct Labelled {
        screen: AnyView,
        frames: Vec<Bounds<Pixels>>,
    }

    impl Render for Labelled {
        fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let blue = rgb(0x0A84FF);
            let place = |bounds: Bounds<Pixels>| {
                div().absolute().left(bounds.left()).top(bounds.top()).w(bounds.size.width).h(bounds.size.height)
            };
            let frames = self.frames.iter().map(|frame| place(*frame).rounded(px(7.)).border_2().border_color(blue));
            // Over all frames: in the middle of a large area, and otherwise on the lower edge, or on the upper one at the
            // bottom of the window.
            let badges = self.frames.iter().enumerate().map(|(index, frame)| {
                let badge = div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .h(BADGE)
                    .min_w(BADGE)
                    .px(px(4.))
                    .rounded_full()
                    .border_1()
                    .border_color(gpui_kit::white())
                    .bg(blue)
                    .text_color(gpui_kit::white())
                    .text_size(px(10.))
                    .font_weight(FontWeight::BOLD)
                    .child((index + 1).to_string());
                // Around a line of text the badge is further out, so that the text can be read.
                let out = if frame.size.height < px(30.) { px(5.) } else { px(0.) };
                let below = frame.bottom() - px(1.) - BADGE / 2. + out;
                let fits = below + BADGE < window.viewport_size().height;
                let top = if frame.size.height > px(100.) {
                    frame.center().y - BADGE / 2.
                } else if fits {
                    below
                } else {
                    frame.top() + px(1.) - BADGE / 2. - out
                };
                let row = Bounds { origin: point(frame.left(), top), size: size(frame.size.width, BADGE) };
                place(row).flex().justify_center().child(badge)
            });
            div().relative().size_full().child(self.screen.clone()).children(frames).children(badges)
        }
    }

    fn parse(mut arguments: impl Iterator<Item = String>) -> Result<Options, Error> {
        let mut options = Options {
            screens: Vec::new(),
            themes: vec![Appearance::Light, Appearance::Dark],
            scale: 2.0,
            size: None,
            steps: Vec::new(),
            labels: Vec::new(),
            crop: None,
            name: None,
            out: "screens".into(),
        };
        while let Some(argument) = arguments.next() {
            let mut value = || arguments.next().ok_or_else(|| format!("{argument} needs a value"));
            match argument.as_str() {
                "--theme" => {
                    options.themes = match value()?.as_str() {
                        "light" => vec![Appearance::Light],
                        "dark" => vec![Appearance::Dark],
                        "both" => options.themes,
                        other => return Err(format!("No theme {other}").into()),
                    }
                }
                "--scale" => options.scale = value()?.parse()?,
                "--size" => {
                    let value = value()?;
                    let (width, height) = value.split_once('x').ok_or("--size is WIDTHxHEIGHT")?;
                    options.size = Some(size(px(width.parse()?), px(height.parse()?)));
                }
                "--click" => options.steps.push(Step::Click(value()?.into())),
                "--hover" => options.steps.push(Step::Hover(value()?.into())),
                "--press" => options.steps.push(Step::Press(value()?)),
                "--label" => options.labels.push(value()?.into()),
                "--crop" => options.crop = Some(value()?.into()),
                "--as" => options.name = Some(value()?),
                "--out" => options.out = value()?.into(),
                name => options.screens.push(SCREENS.iter().find(|screen| screen.name == name).ok_or_else(|| {
                    let names: Vec<_> = SCREENS.iter().map(|screen| screen.name).collect();
                    format!("No screen {name}. There are: {}", names.join(", "))
                })?),
            }
        }
        if options.screens.is_empty() {
            options.screens = SCREENS.iter().collect();
        }
        Ok(options)
    }

    pub fn run(arguments: impl Iterator<Item = String>) -> Result<(), Error> {
        let options = parse(arguments)?;
        std::fs::create_dir_all(&options.out)?;
        for screen in &options.screens {
            for &theme in &options.themes {
                let theme_name = if theme == Appearance::Dark { "dark" } else { "light" };
                let file = match &options.name {
                    Some(name) => format!("{name}.png"),
                    None => format!("{}-{theme_name}.png", screen.name),
                };
                let path = options.out.join(file);
                draw(screen, theme, &options)?.save(&path)?;
                println!("{}", path.display());
            }
        }
        Ok(())
    }

    /// Each screen gets an app of its own, so that none is marked by the one before.
    fn draw(screen: &Screen, theme: Appearance, options: &Options) -> Result<image::RgbaImage, Error> {
        let text = current_platform(true).text_system();
        let mut cx = HeadlessAppContext::with_platform(text, Arc::new(AppAssets), current_headless_renderer);
        cx.update(|cx| {
            baudfox_app::app::init(cx);
            set_appearance(theme, cx);
        });
        let build = screen.build;
        let mut labelled = None;
        let window: AnyWindowHandle = cx
            .open_window(options.size.unwrap_or(screen.size), |window, cx| {
                let screen = build(window, cx);
                let view = cx.new(|_| Labelled { screen, frames: Vec::new() });
                labelled = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })?
            .into();
        // The demo has settings of its own, with an appearance in them.
        cx.update(|cx| set_appearance(theme, cx));
        cx.simulate_window_scale_factor_change(window, options.scale);
        settle(&mut cx, window)?;
        for step in &options.steps {
            cx.update_window(window, |_, window, cx| -> Result<(), Error> {
                match step {
                    Step::Click(name) => {
                        let at = locate(window, name)?.center();
                        window.pointer_move(at, None, cx);
                        window.pointer_down(at, MouseButton::Left, cx);
                        window.pointer_up(at, MouseButton::Left, cx);
                    }
                    Step::Hover(name) => window.pointer_move(locate(window, name)?.center(), None, cx),
                    Step::Press(keys) => window.press(keys, cx),
                }
                Ok(())
            })??;
            settle(&mut cx, window)?;
        }
        let crop = match &options.crop {
            Some(name) => Some(cx.update_window(window, |_, window, _| locate(window, name))??),
            None => None,
        };
        let frames = cx.update_window(window, |_, window, _| {
            let frame = |name| -> Result<Bounds<Pixels>, Error> {
                let element = locate(window, name)?;
                // Areas of the window touch each other, so their frames go inside them.
                let is_area = element.size.width > px(250.) && element.size.height > px(30.);
                Ok(element.dilate(px(if is_area { -FRAME } else { FRAME })))
            };
            options.labels.iter().map(frame).collect::<Result<Vec<_>, Error>>()
        })??;
        if let Some(labelled) = labelled {
            cx.update(|cx| {
                labelled.update(cx, |labelled, cx| {
                    labelled.frames = frames;
                    cx.notify();
                });
            });
        }
        settle(&mut cx, window)?;
        let picture = cx.capture_screenshot(window)?;
        let Some(crop) = crop else { return Ok(picture) };
        // Whole pixels, and within the picture.
        let pixel =
            |points: Pixels, most: u32| (f32::from(points) * options.scale).round().clamp(0., most as f32) as u32;
        let (left, right) =
            (pixel(crop.left() - px(MARGIN), picture.width()), pixel(crop.right() + px(MARGIN), picture.width()));
        let (top, bottom) =
            (pixel(crop.top() - px(MARGIN), picture.height()), pixel(crop.bottom() + px(MARGIN), picture.height()));
        Ok(image::imageops::crop_imm(&picture, left, top, right - left, bottom - top).to_image())
    }

    /// Where the one element with this id or, failing that, this spoken name.
    fn locate(window: &Window, name: &SharedString) -> Result<Bounds<Pixels>, Error> {
        let mut found = window.find_all(name.clone());
        if found.is_empty() {
            found = window.find_all_by_label(name);
        }
        match found.as_slice() {
            [element] => Ok(element.bounds()),
            [] => {
                let names: Vec<String> =
                    window.elements().iter().filter_map(|element| Some(element.label()?.to_string())).collect();
                Err(format!("Nothing is called {name}. There are: {}", names.join(", ")).into())
            }
            several => Err(format!("{} elements are called {name}", several.len()).into()),
        }
    }

    /// Runs what is waiting and lets animations finish. They go by the real clock; timers by the simulated one.
    fn settle(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> Result<(), Error> {
        for _ in 0..10 {
            cx.run_until_parked();
            cx.advance_clock(Duration::from_millis(100));
            std::thread::sleep(Duration::from_millis(40));
            cx.update_window(window, |_, window, cx| window.render_frame(cx))?;
        }
        Ok(())
    }
}
