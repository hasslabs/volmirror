//! Watches one audio endpoint and reports volume/mute changes and availability.
//!
//! Generic over the volume source so the logic can be tested without COM: the
//! app plugs in the real IAudioEndpointVolume, the tests a fake.

/// Scalar is the slider position, 0.0-1.0. Deliberately not the device's own
/// dB: Windows derives that from the device's volume range, and the UCA202
/// declares -128 dB, which stretches the curve so the top of the slider barely
/// moves.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VolumeReading {
    pub scalar: f32,
    pub muted: bool,
}

/// A failed read: the HRESULT, e.g. AUDCLNT_E_DEVICE_INVALIDATED on unplug.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadError(pub i32);

pub trait VolumeSource {
    fn read(&mut self) -> Result<VolumeReading, ReadError>;
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WatchEvent {
    /// On every observed change, and once after each successful attach.
    Changed(VolumeReading),
    /// The device became available (true) or went away (false).
    Availability(bool),
}

pub struct Watcher<S> {
    source: Option<S>,
    last: Option<VolumeReading>,
    ticks_until_retry: u32,
    retry_ticks: u32,
}

impl<S: VolumeSource> Watcher<S> {
    pub fn new(poll_interval_ms: u32) -> Self {
        Watcher {
            source: None,
            last: None,
            ticks_until_retry: 0,
            // Re-enumerating every 50 ms while the device is off would run ~576k
            // full device scans over a night. Once a second is plenty.
            retry_ticks: (1000 / poll_interval_ms.max(1)).max(1),
        }
    }

    pub fn is_attached(&self) -> bool {
        self.source.is_some()
    }

    /// The attached source, for the shell to reach what else it carries.
    pub fn source_mut(&mut self) -> Option<&mut S> {
        self.source.as_mut()
    }

    /// Adopts a freshly opened endpoint. The next poll reports its reading even
    /// if it equals the one seen before the device went away, so the preamp is
    /// re-mirrored once it returns.
    pub fn attach(&mut self, source: S) -> WatchEvent {
        self.source = Some(source);
        self.last = None;
        WatchEvent::Availability(true)
    }

    /// Drops the endpoint (releasing it) and forgets the last reading.
    pub fn detach(&mut self) -> Option<WatchEvent> {
        self.last = None;
        self.source.take().map(|_| WatchEvent::Availability(false))
    }

    /// Makes the next poll while detached try to attach at once, for when Windows
    /// reports a device change instead of waiting out the throttle.
    pub fn retry_now(&mut self) {
        self.ticks_until_retry = 0;
    }

    /// One tick. While attached, reads the endpoint and reports a change; while
    /// detached, calls `try_attach` at most about once a second.
    pub fn poll(&mut self, try_attach: impl FnOnce() -> Option<S>) -> Option<WatchEvent> {
        let Some(source) = self.source.as_mut() else {
            if self.ticks_until_retry > 0 {
                self.ticks_until_retry -= 1;
                return None;
            }

            self.ticks_until_retry = self.retry_ticks;
            return try_attach().map(|s| self.attach(s));
        };

        match source.read() {
            // Device unplugged or driver reloaded mid-poll. Every COM failure is
            // a Result here, so there is no exception filter to keep in step.
            Err(_) => self.detach(),
            Ok(reading) if self.last == Some(reading) => None,
            Ok(reading) => {
                self.last = Some(reading);
                Some(WatchEvent::Changed(reading))
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    const DEVICE_INVALIDATED: i32 = 0x8889_0004_u32 as i32; // AUDCLNT_E_DEVICE_INVALIDATED

    /// A stand-in endpoint whose state the test changes through shared handles.
    #[derive(Clone)]
    pub struct FakeEndpoint {
        pub scalar: Rc<Cell<f32>>,
        pub muted: Rc<Cell<bool>>,
        pub scalar_hr: Rc<Cell<i32>>,
        pub mute_hr: Rc<Cell<i32>>,
        pub reads: Rc<Cell<u32>>,
    }

    impl FakeEndpoint {
        pub fn new() -> Self {
            FakeEndpoint {
                scalar: Rc::new(Cell::new(0.5)),
                muted: Rc::new(Cell::new(false)),
                scalar_hr: Rc::new(Cell::new(0)),
                mute_hr: Rc::new(Cell::new(0)),
                reads: Rc::new(Cell::new(0)),
            }
        }
    }

    impl VolumeSource for FakeEndpoint {
        fn read(&mut self) -> Result<VolumeReading, ReadError> {
            self.reads.set(self.reads.get() + 1);
            if self.scalar_hr.get() != 0 {
                return Err(ReadError(self.scalar_hr.get()));
            }
            if self.mute_hr.get() != 0 {
                return Err(ReadError(self.mute_hr.get()));
            }
            Ok(VolumeReading { scalar: self.scalar.get(), muted: self.muted.get() })
        }
    }

    fn r(scalar: f32, muted: bool) -> VolumeReading {
        VolumeReading { scalar, muted }
    }

    fn attached() -> (Watcher<FakeEndpoint>, FakeEndpoint) {
        let fake = FakeEndpoint::new();
        let mut w = Watcher::new(50);
        w.attach(fake.clone());
        (w, fake)
    }

    fn no_attach() -> Option<FakeEndpoint> {
        panic!("must not enumerate devices here")
    }

    #[test]
    fn first_poll_reports_the_reading() {
        let (mut w, fake) = attached();
        fake.scalar.set(0.25);
        fake.muted.set(true);

        assert_eq!(w.poll(no_attach), Some(WatchEvent::Changed(r(0.25, true))));
        assert!(w.is_attached());
    }

    #[test]
    fn unchanged_reading_is_not_reported_again() {
        // Polling runs 20 times a second; re-reporting an identical reading would
        // redo the write path and tooltip on every tick.
        let (mut w, fake) = attached();

        let events: Vec<_> = (0..3).filter_map(|_| w.poll(no_attach)).collect();

        assert_eq!(events.len(), 1);
        assert_eq!(fake.reads.get(), 3);
    }

    #[test]
    fn volume_or_mute_change_is_reported() {
        let (mut w, fake) = attached();

        let mut events = vec![w.poll(no_attach)];
        fake.scalar.set(0.75);
        events.push(w.poll(no_attach));
        fake.muted.set(true);
        events.push(w.poll(no_attach));

        assert_eq!(
            events,
            vec![
                Some(WatchEvent::Changed(r(0.5, false))),
                Some(WatchEvent::Changed(r(0.75, false))),
                Some(WatchEvent::Changed(r(0.75, true))),
            ]
        );
    }

    #[test]
    fn failing_read_detaches_and_reports_unavailable() {
        for (scalar_hr, mute_hr) in [(DEVICE_INVALIDATED, 0), (0, DEVICE_INVALIDATED)] {
            let (mut w, fake) = attached();
            fake.scalar_hr.set(scalar_hr);
            fake.mute_hr.set(mute_hr);

            assert_eq!(w.poll(no_attach), Some(WatchEvent::Availability(false)));
            assert!(!w.is_attached());
        }
    }

    #[test]
    fn after_reattach_the_same_reading_is_reported_again() {
        // Detach clears the last reading, so the tray re-mirrors the volume once
        // the device returns, even if the slider never moved while it was gone.
        let (mut w, fake) = attached();
        let first = w.poll(no_attach);
        fake.scalar_hr.set(DEVICE_INVALIDATED);
        w.poll(no_attach);

        fake.scalar_hr.set(0);
        w.attach(fake.clone());
        let again = w.poll(no_attach);

        assert_eq!(first, Some(WatchEvent::Changed(r(0.5, false))));
        assert_eq!(again, first);
    }

    #[test]
    fn while_detached_reattach_is_throttled() {
        // 50 ms ticks: one attach attempt, then 20 quiet ticks, then the next.
        let mut w: Watcher<FakeEndpoint> = Watcher::new(50);
        let attempts = Cell::new(0);
        let try_attach = || {
            attempts.set(attempts.get() + 1);
            None
        };

        for _ in 0..21 {
            assert_eq!(w.poll(try_attach), None);
        }
        assert_eq!(attempts.get(), 1);

        assert_eq!(w.poll(try_attach), None);
        assert_eq!(attempts.get(), 2);
        assert!(!w.is_attached());
    }

    #[test]
    fn retry_now_skips_the_throttle() {
        let mut w: Watcher<FakeEndpoint> = Watcher::new(50);
        w.poll(|| None);

        w.retry_now();
        let fake = FakeEndpoint::new();
        assert_eq!(w.poll(|| Some(fake.clone())), Some(WatchEvent::Availability(true)));
        assert!(w.is_attached());
        assert_eq!(fake.reads.get(), 0);
    }

    #[test]
    fn slow_poll_interval_still_retries_every_tick() {
        let mut w: Watcher<FakeEndpoint> = Watcher::new(5000);
        let attempts = Cell::new(0);
        for _ in 0..4 {
            w.poll(|| {
                attempts.set(attempts.get() + 1);
                None
            });
        }
        // retry_ticks is at least 1, so every other tick attempts.
        assert_eq!(attempts.get(), 2);
    }

    #[test]
    fn detach_drops_the_endpoint() {
        let (mut w, _fake) = attached();

        assert_eq!(w.detach(), Some(WatchEvent::Availability(false)));
        assert!(!w.is_attached());
        assert_eq!(w.detach(), None);
    }
}
