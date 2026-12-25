//! Native Linux Wayland trackpad pinch-to-zoom listener (`zwp_pointer_gestures_v1`).
//!
//! `winit 0.30` does not implement `WindowEvent::PinchGesture` on Linux Wayland, so
//! trackpad pinch gestures are silently dropped by `eframe`. This module attaches a
//! lightweight, dedicated `wl_event_queue` onto `eframe`'s existing `wl_display`
//! connection to receive real-time two-finger pinch scale and pan deltas directly
//! from the Wayland compositor — matching native macOS image zoom behavior.

#[derive(Debug, Clone, Copy, Default)]
pub struct PinchDelta {
    pub zoom_factor: f32,
    pub pan_delta: [f32; 2],
    pub active: bool,
}

#[cfg(target_os = "linux")]
mod imp {
    use super::PinchDelta;
    use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
    use wayland_backend::sys::client::Backend;
    use wayland_client::protocol::{wl_pointer, wl_registry, wl_seat};
    use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum};
    use wayland_protocols::wp::pointer_gestures::zv1::client::{
        zwp_pointer_gesture_pinch_v1::{self, ZwpPointerGesturePinchV1},
        zwp_pointer_gestures_v1::ZwpPointerGesturesV1,
    };

    struct PinchState {
        seat: Option<wl_seat::WlSeat>,
        gestures: Option<ZwpPointerGesturesV1>,
        pointer: Option<wl_pointer::WlPointer>,
        pinch: Option<ZwpPointerGesturePinchV1>,
        has_pointer_cap: bool,

        active: bool,
        last_scale: f64,
        pending_zoom: f32,
        pending_pan: [f32; 2],
    }

    impl PinchState {
        fn new() -> Self {
            Self {
                seat: None,
                gestures: None,
                pointer: None,
                pinch: None,
                has_pointer_cap: false,
                active: false,
                last_scale: 1.0,
                pending_zoom: 1.0,
                pending_pan: [0.0, 0.0],
            }
        }

        fn maybe_bind_pinch(&mut self, qh: &QueueHandle<Self>) {
            if self.pinch.is_some() || !self.has_pointer_cap {
                return;
            }
            let (Some(seat), Some(gestures)) = (&self.seat, &self.gestures) else {
                return;
            };
            let pointer = seat.get_pointer(qh, ());
            let pinch = gestures.get_pinch_gesture(&pointer, qh, ());
            self.pointer = Some(pointer);
            self.pinch = Some(pinch);
        }
    }

    impl Dispatch<wl_registry::WlRegistry, ()> for PinchState {
        fn event(
            state: &mut Self,
            registry: &wl_registry::WlRegistry,
            event: wl_registry::Event,
            _: &(),
            _: &Connection,
            qh: &QueueHandle<Self>,
        ) {
            if let wl_registry::Event::Global {
                name,
                interface,
                version,
            } = event
            {
                match interface.as_str() {
                    "wl_seat" if state.seat.is_none() => {
                        let seat = registry.bind::<wl_seat::WlSeat, _, _>(
                            name,
                            version.min(7),
                            qh,
                            (),
                        );
                        state.seat = Some(seat);
                    }
                    "zwp_pointer_gestures_v1" if state.gestures.is_none() => {
                        let gestures = registry.bind::<ZwpPointerGesturesV1, _, _>(
                            name,
                            version.min(3),
                            qh,
                            (),
                        );
                        state.gestures = Some(gestures);
                        state.maybe_bind_pinch(qh);
                    }
                    _ => {}
                }
            }
        }
    }

    impl Dispatch<wl_seat::WlSeat, ()> for PinchState {
        fn event(
            state: &mut Self,
            _: &wl_seat::WlSeat,
            event: wl_seat::Event,
            _: &(),
            _: &Connection,
            qh: &QueueHandle<Self>,
        ) {
            if let wl_seat::Event::Capabilities {
                capabilities: WEnum::Value(caps),
            } = event
            {
                if caps.contains(wl_seat::Capability::Pointer) {
                    state.has_pointer_cap = true;
                    state.maybe_bind_pinch(qh);
                }
            }
        }
    }

    impl Dispatch<wl_pointer::WlPointer, ()> for PinchState {
        fn event(
            _: &mut Self,
            _: &wl_pointer::WlPointer,
            _: wl_pointer::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<ZwpPointerGesturesV1, ()> for PinchState {
        fn event(
            _: &mut Self,
            _: &ZwpPointerGesturesV1,
            _: <ZwpPointerGesturesV1 as wayland_client::Proxy>::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<ZwpPointerGesturePinchV1, ()> for PinchState {
        fn event(
            state: &mut Self,
            _: &ZwpPointerGesturePinchV1,
            event: zwp_pointer_gesture_pinch_v1::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            match event {
                zwp_pointer_gesture_pinch_v1::Event::Begin { .. } => {
                    state.active = true;
                    state.last_scale = 1.0;
                }
                zwp_pointer_gesture_pinch_v1::Event::Update {
                    dx, dy, scale, ..
                } => {
                    if scale > 1e-4 && state.last_scale > 1e-4 {
                        let ratio = (scale / state.last_scale) as f32;
                        if ratio.is_finite() && ratio > 0.25 && ratio < 4.0 {
                            state.pending_zoom *= ratio;
                        }
                    }
                    state.last_scale = scale;
                    state.pending_pan[0] += dx as f32;
                    state.pending_pan[1] += dy as f32;
                    state.active = true;
                }
                zwp_pointer_gesture_pinch_v1::Event::End { .. } => {
                    state.active = false;
                    state.last_scale = 1.0;
                }
                _ => {}
            }
        }
    }

    pub struct WaylandPinchListener {
        conn: Connection,
        event_queue: EventQueue<PinchState>,
        state: PinchState,
    }

    impl WaylandPinchListener {
        pub fn try_new(cc: &eframe::CreationContext<'_>) -> Option<Self> {
            let display_handle = cc.display_handle().ok()?;
            let RawDisplayHandle::Wayland(wl) = display_handle.as_raw() else {
                return None;
            };

            let backend = unsafe { Backend::from_foreign_display(wl.display.as_ptr().cast()) };
            let conn = Connection::from_backend(backend);
            let mut event_queue: EventQueue<PinchState> = conn.new_event_queue();
            let qh = event_queue.handle();

            let mut state = PinchState::new();
            let display = conn.display();
            let _registry = display.get_registry(&qh, ());

            // Two quick roundtrips: (1) discover globals, (2) receive wl_seat capabilities & bind pinch gesture
            let _ = event_queue.roundtrip(&mut state);
            state.maybe_bind_pinch(&qh);
            let _ = event_queue.roundtrip(&mut state);
            let _ = conn.flush();

            if state.pinch.is_none() {
                return None;
            }

            Some(Self {
                conn,
                event_queue,
                state,
            })
        }

        pub fn poll(&mut self) -> PinchDelta {
            let _ = self.conn.flush();
            let _ = self.event_queue.dispatch_pending(&mut self.state);

            let out = PinchDelta {
                zoom_factor: self.state.pending_zoom,
                pan_delta: self.state.pending_pan,
                active: self.state.active,
            };
            self.state.pending_zoom = 1.0;
            self.state.pending_pan = [0.0, 0.0];
            out
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    use super::PinchDelta;

    pub struct WaylandPinchListener;

    impl WaylandPinchListener {
        pub fn try_new(_cc: &eframe::CreationContext<'_>) -> Option<Self> {
            None
        }

        pub fn poll(&mut self) -> PinchDelta {
            PinchDelta {
                zoom_factor: 1.0,
                pan_delta: [0.0, 0.0],
                active: false,
            }
        }
    }
}

pub use imp::WaylandPinchListener;
