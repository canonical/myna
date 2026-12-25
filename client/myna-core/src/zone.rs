//! Regions of the pipeline for the profiler (`.kb/profiling.md`).
//!
//! `let _z = zone::enter("name");` times the scope it lives in, `zone::mark`
//! stamps a moment. Without the `profile` feature both are empty inline
//! functions and the guard is a zero-sized type with no `Drop`: nothing is
//! compiled in. With it, nothing is written unless `MYNA_PROFILE_DIR` names
//! a directory; then every process appends JSON lines to its own file there,
//! stamped with `CLOCK_MONOTONIC`, the clock the Python backend stamps too
//! (`time.monotonic_ns`), so a daemon and a backend share one timeline.

#[cfg(not(feature = "profile"))]
mod imp {
    /// A timed region; nothing without the `profile` feature.
    #[derive(Debug)]
    pub struct Zone;

    #[inline]
    #[must_use]
    pub fn enter(_name: &'static str) -> Zone {
        Zone
    }

    #[inline]
    pub fn mark(_name: &'static str) {}
}

#[cfg(feature = "profile")]
mod imp {
    use std::fs::File;
    use std::io::{LineWriter, Write};
    use std::sync::{Mutex, OnceLock};

    static SINK: OnceLock<Option<Mutex<LineWriter<File>>>> = OnceLock::new();

    fn now_ns() -> u64 {
        let t = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
        u64::try_from(t.tv_sec)
            .unwrap_or(0)
            .saturating_mul(1_000_000_000)
            .saturating_add(u64::try_from(t.tv_nsec).unwrap_or(0))
    }

    fn sink() -> Option<&'static Mutex<LineWriter<File>>> {
        SINK.get_or_init(|| {
            let dir = std::env::var_os("MYNA_PROFILE_DIR")?;
            let name = std::env::var("MYNA_PROFILE_NAME").unwrap_or_else(|_| "myna".into());
            let path =
                std::path::Path::new(&dir).join(format!("{name}-{}.jsonl", std::process::id()));
            File::create(path)
                .ok()
                .map(|f| Mutex::new(LineWriter::new(f)))
        })
        .as_ref()
    }

    fn write(name: &str, start: u64, duration: u64) {
        let Some(sink) = sink() else { return };
        let tid = rustix::thread::gettid().as_raw_nonzero();
        let line = format!(
            "{{\"p\":{},\"t\":{tid},\"n\":\"{name}\",\"s\":{start},\"d\":{duration}}}\n",
            std::process::id()
        );
        let mut out = sink
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if out.write_all(line.as_bytes()).is_err() {
            crate::info_log!("zone", "the profile file cannot be written");
        }
    }

    /// A timed region, written when it ends.
    #[derive(Debug)]
    pub struct Zone {
        name: &'static str,
        start: u64,
    }

    #[must_use]
    pub fn enter(name: &'static str) -> Zone {
        Zone {
            name,
            start: if sink().is_some() { now_ns() } else { 0 },
        }
    }

    pub fn mark(name: &'static str) {
        if sink().is_some() {
            write(name, now_ns(), 0);
        }
    }

    impl Drop for Zone {
        fn drop(&mut self) {
            if self.start != 0 {
                write(self.name, self.start, now_ns().saturating_sub(self.start));
            }
        }
    }
}

pub use imp::{Zone, enter, mark};

#[cfg(all(test, not(feature = "profile")))]
mod tests {
    #[test]
    fn a_zone_is_nothing_without_the_feature() {
        assert_eq!(size_of::<super::Zone>(), 0);
        assert!(!std::mem::needs_drop::<super::Zone>());
    }
}
