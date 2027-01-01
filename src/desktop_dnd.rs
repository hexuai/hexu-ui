use egui::{Context, Pos2};
use std::path::PathBuf;

#[derive(Default)]
pub(crate) enum DragPosition {
    #[default]
    Egui,
    #[cfg(any(target_os = "linux", target_os = "macos", windows, test))]
    Platform(Option<Pos2>),
}

impl DragPosition {
    pub(crate) fn get(&self, ctx: &Context) -> Option<Pos2> {
        match self {
            Self::Egui => ctx.input(|i| i.pointer.hover_pos()),
            #[cfg(any(target_os = "linux", target_os = "macos", windows, test))]
            Self::Platform(pos) => *pos,
        }
    }
}

pub(crate) struct PositionedDrop {
    pub(crate) paths: Vec<PathBuf>,
    pub(crate) pos: Option<Pos2>,
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod native {
    use super::DragPosition;
    use crate::state::AppState;
    use egui::{Context, Pos2, RawInput};
    use std::time::Duration;
    use winit::raw_window_handle::{HasWindowHandle as _, RawWindowHandle};

    // The file-hover event only arrives on entry. Sample while files are over the window.
    const HOVER_INTERVAL: Duration = Duration::from_millis(32);

    pub(crate) struct DesktopDrag {
        #[cfg(target_os = "linux")]
        x11: x11::X11Drag,
        #[cfg(target_os = "macos")]
        view: std::ptr::NonNull<std::ffi::c_void>,
        #[cfg(windows)]
        hwnd: windows_sys::Win32::Foundation::HWND,
    }

    impl DesktopDrag {
        pub(crate) fn new(cc: &eframe::CreationContext<'_>) -> Option<Self> {
            match cc.window_handle().ok()?.as_raw() {
                #[cfg(target_os = "linux")]
                RawWindowHandle::Xlib(handle) => Some(Self {
                    x11: x11::X11Drag::spawn(handle.window.try_into().ok()?, cc.egui_ctx.clone())?,
                }),
                #[cfg(target_os = "linux")]
                RawWindowHandle::Xcb(handle) => Some(Self {
                    x11: x11::X11Drag::spawn(handle.window.get(), cc.egui_ctx.clone())?,
                }),
                #[cfg(target_os = "macos")]
                RawWindowHandle::AppKit(handle) => Some(Self {
                    view: handle.ns_view,
                }),
                #[cfg(windows)]
                RawWindowHandle::Win32(handle) => Some(Self {
                    hwnd: handle.hwnd.get() as _,
                }),
                _ => None,
            }
        }

        pub(crate) fn sample(&mut self, ctx: &Context, input: &mut RawInput, state: &mut AppState) {
            let hovering = !input.hovered_files.is_empty();
            let dropping = !input.dropped_files.is_empty();

            #[cfg(target_os = "linux")]
            self.x11.collect(input, &mut state.positioned_file_drops);

            if !hovering && !dropping {
                state.desktop_drag_pos = DragPosition::Platform(None);
                return;
            }
            if hovering {
                ctx.request_repaint_after(HOVER_INTERVAL);
            }

            let zoom = ctx.zoom_factor();
            #[cfg(any(target_os = "linux", windows))]
            let pixels_per_point = zoom * input.viewport().native_pixels_per_point.unwrap_or(1.0);

            #[cfg(target_os = "linux")]
            let pos = self
                .x11
                .sample(input, pixels_per_point, &mut state.positioned_file_drops);
            #[cfg(windows)]
            let pos = windows_position(self.hwnd, pixels_per_point);
            #[cfg(target_os = "macos")]
            let pos = macos_position(self.view, zoom);

            state.desktop_drag_pos = DragPosition::Platform(pos);
        }
    }

    #[cfg(windows)]
    fn windows_position(hwnd: windows_sys::Win32::Foundation::HWND, scale: f32) -> Option<Pos2> {
        use windows_sys::Win32::{
            Foundation::POINT, Graphics::Gdi::ScreenToClient, UI::WindowsAndMessaging::GetCursorPos,
        };

        let mut point = POINT::default();
        // The HWND belongs to eframe and stays live until its App is dropped.
        if unsafe { GetCursorPos(&mut point) != 0 && ScreenToClient(hwnd, &mut point) != 0 } {
            Some(super::to_egui_points(point.x as f32, point.y as f32, scale))
        } else {
            None
        }
    }

    #[cfg(target_os = "macos")]
    fn macos_position(view: std::ptr::NonNull<std::ffi::c_void>, zoom: f32) -> Option<Pos2> {
        // The NSView belongs to eframe. Only access it on AppKit's main thread.
        objc2_foundation::MainThreadMarker::new()?;
        let view = unsafe { view.cast::<objc2_app_kit::NSView>().as_ref() };
        let window = view.window()?;
        let point =
            view.convertPoint_fromView(unsafe { window.mouseLocationOutsideOfEventStream() }, None);
        let bounds = view.bounds();
        Some(super::appkit_to_egui(
            (point.x - bounds.origin.x) as f32,
            (point.y - bounds.origin.y) as f32,
            bounds.size.height as f32,
            view.isFlipped(),
            zoom,
        ))
    }

    #[cfg(target_os = "linux")]
    mod x11 {
        use super::{Context, HOVER_INTERVAL, Pos2, RawInput};
        use crate::desktop_dnd::PositionedDrop;
        use crossbeam_channel::{Receiver, Sender};
        use std::path::PathBuf;
        use std::time::Instant;
        use x11rb::protocol::xproto::ConnectionExt as _;

        struct Query {
            hover_session: u64,
            drop: Option<(Vec<PathBuf>, f32)>,
        }

        pub(super) struct X11Drag {
            requests: Sender<Query>,
            replies: Receiver<(Query, Option<(i16, i16)>)>,
            hovering: bool,
            hover_session: u64,
            hover_in_flight: bool,
            next_hover: Instant,
            hover_pos: Option<(i16, i16)>,
        }

        impl X11Drag {
            pub(super) fn spawn(window: u32, ctx: Context) -> Option<Self> {
                let (requests, work) = crossbeam_channel::unbounded::<Query>();
                let (results, replies) = crossbeam_channel::unbounded();
                std::thread::Builder::new()
                    .name("x11-file-drag".into())
                    .spawn(move || {
                        let mut connection = None;
                        let mut last_hover = None;
                        for query in work {
                            // Use a separate connection so the X server round trip cannot stall winit.
                            let pos = (|| {
                                if connection.is_none() {
                                    connection = Some(x11rb::connect(None).ok()?.0);
                                }
                                let reply = connection
                                    .as_ref()?
                                    .query_pointer(window)
                                    .ok()?
                                    .reply()
                                    .ok()?;
                                reply.same_screen.then_some((reply.win_x, reply.win_y))
                            })();
                            let sample = (query.hover_session, pos);
                            let repaint =
                                query.drop.is_some() || last_hover.replace(sample) != Some(sample);
                            if results.send((query, pos)).is_err() {
                                break;
                            }
                            if repaint {
                                ctx.request_repaint();
                            }
                        }
                    })
                    .ok()?;
                Some(Self {
                    requests,
                    replies,
                    hovering: false,
                    hover_session: 0,
                    hover_in_flight: false,
                    next_hover: Instant::now(),
                    hover_pos: None,
                })
            }

            pub(super) fn collect(&mut self, input: &RawInput, drops: &mut Vec<PositionedDrop>) {
                let hovering = !input.hovered_files.is_empty();
                if hovering != self.hovering {
                    self.hovering = hovering;
                    self.hover_session = self.hover_session.wrapping_add(1);
                    self.hover_pos = None;
                    self.next_hover = Instant::now();
                }
                while let Ok((query, pos)) = self.replies.try_recv() {
                    match query.drop {
                        Some((paths, scale)) => drops.push(PositionedDrop {
                            paths,
                            pos: Self::scaled(pos, scale),
                        }),
                        None => {
                            self.hover_in_flight = false;
                            if query.hover_session == self.hover_session {
                                self.hover_pos = pos;
                            }
                        }
                    }
                }
            }

            pub(super) fn sample(
                &mut self,
                input: &mut RawInput,
                scale: f32,
                drops: &mut Vec<PositionedDrop>,
            ) -> Option<Pos2> {
                if !input.dropped_files.is_empty() {
                    let paths = std::mem::take(&mut input.dropped_files)
                        .into_iter()
                        .map(|file| file.path().to_owned())
                        .collect::<Vec<_>>();
                    if let Err(error) = self.requests.send(Query {
                        hover_session: self.hover_session,
                        drop: Some((paths, scale)),
                    }) {
                        if let Some((paths, _)) = error.0.drop {
                            drops.push(PositionedDrop { paths, pos: None });
                        }
                    }
                } else if self.hovering && !self.hover_in_flight {
                    let now = Instant::now();
                    if now >= self.next_hover {
                        self.next_hover = now + HOVER_INTERVAL;
                        self.hover_in_flight = self
                            .requests
                            .send(Query {
                                hover_session: self.hover_session,
                                drop: None,
                            })
                            .is_ok();
                    }
                }
                Self::scaled(self.hover_pos, scale)
            }

            fn scaled(pos: Option<(i16, i16)>, scale: f32) -> Option<Pos2> {
                pos.map(|(x, y)| {
                    crate::desktop_dnd::to_egui_points(f32::from(x), f32::from(y), scale)
                })
            }
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub(crate) use native::DesktopDrag;

#[cfg(any(target_os = "linux", target_os = "macos", windows, test))]
fn to_egui_points(x: f32, y: f32, scale: f32) -> Pos2 {
    egui::pos2(x / scale, y / scale)
}

#[cfg(any(target_os = "macos", test))]
fn appkit_to_egui(x: f32, y: f32, height: f32, flipped: bool, zoom: f32) -> Pos2 {
    to_egui_points(x, if flipped { y } else { height - y }, zoom)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_pixels_use_the_egui_scale() {
        assert_eq!(to_egui_points(180.0, 300.0, 1.5), egui::pos2(120.0, 200.0));
        assert_eq!(to_egui_points(-200.0, 60.0, 2.0), egui::pos2(-100.0, 30.0));
    }

    #[test]
    fn appkit_points_use_the_view_orientation_and_egui_zoom() {
        let expected = egui::pos2(40.0, 120.0);
        assert_eq!(appkit_to_egui(50.0, 100.0, 250.0, false, 1.25), expected);
        assert_eq!(appkit_to_egui(50.0, 150.0, 250.0, true, 1.25), expected);
    }
}
