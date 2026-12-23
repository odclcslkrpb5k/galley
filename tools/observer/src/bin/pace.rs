//! Throwaway (stage 2): pace PROGRAM ARGS... runs a program that scrolls and then exits, and prints
//! how evenly its window changed: gaps between DAMAGE of the window, bursts within 3 ms being one.
use std::{
    error::Error,
    process::Command,
    thread::sleep,
    time::{Duration, Instant},
};
use x11rb::{
    connection::Connection,
    protocol::{
        Event,
        damage::{self, ConnectionExt as _},
        xproto::*,
    },
};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (c, screen) = x11rb::connect(None)?;
    let root = c.setup().roots[screen].root;
    c.damage_query_version(1, 1)?.reply()?;
    let pid_atom = c.intern_atom(false, b"_NET_WM_PID")?.reply()?.atom;
    let on_root = ChangeWindowAttributesAux::new().event_mask(EventMask::SUBSTRUCTURE_NOTIFY);
    c.change_window_attributes(root, &on_root)?.check()?;
    let mut child = Command::new(&args[0]).args(&args[1..]).spawn()?;
    let (pid, start) = (child.id(), Instant::now());
    let mut ours = None;
    let mut frames: Vec<Instant> = Vec::new();
    while child.try_wait()?.is_none() && start.elapsed() < Duration::from_secs(90) {
        while let Some(event) = c.poll_for_event()? {
            let now = Instant::now();
            match event {
                Event::CreateNotify(e) => {
                    let id = c.generate_id()?;
                    let level = damage::ReportLevel::RAW_RECTANGLES;
                    c.damage_create(id, e.window, level)?.ignore_error();
                    c.flush()?;
                }
                Event::DamageNotify(e) if e.area.height > 300 => {
                    if ours.is_none() {
                        let of =
                            c.get_property(false, e.drawable, pid_atom, AtomEnum::CARDINAL, 0, 1)?;
                        let is_ours = of
                            .reply()
                            .is_ok_and(|of| of.value32().and_then(|mut v| v.next()) == Some(pid));
                        if is_ours {
                            ours = Some(e.drawable);
                        }
                    }
                    let is_new = frames
                        .last()
                        .is_none_or(|last| now.duration_since(*last) > Duration::from_millis(3));
                    if ours == Some(e.drawable) && is_new {
                        frames.push(now);
                    }
                }
                _ => {}
            }
        }
        sleep(Duration::from_micros(100));
    }
    // The first frames are the start, not the scrolling.
    let mut gaps: Vec<u128> =
        frames.windows(2).skip(10).map(|w| w[1].duration_since(w[0]).as_micros()).collect();
    gaps.sort_unstable();
    let at = |percent: usize| gaps.get(gaps.len() * percent / 100).copied().unwrap_or(0);
    let late = gaps.iter().filter(|gap| **gap > 25_000).count();
    println!(
        "seen={} late={late} p50={} p90={} p99={} max={}",
        gaps.len(),
        at(50),
        at(90),
        at(99),
        gaps.last().copied().unwrap_or(0)
    );
    Ok(())
}
