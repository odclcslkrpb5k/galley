//! For scripts/side-by-side: observer CLASS PROGRAM ARGS... Spawns the program and reports, in
//! microseconds from just before the spawn, when its window was made, mapped and first held text.
//! Text: dark pixels in the window's upper left, looked for after each DAMAGE event; the time is
//! that of the event's arrival. Then ends the program it started.
use std::{
    collections::HashMap,
    error::Error,
    process::Command,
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

    let t0 = Instant::now();
    let mut child = Command::new(&args[1]).args(&args[2..]).spawn()?;
    let spawned = t0.elapsed();
    let found = observe(&c, root, child.id(), pid_atom, t0);
    child.kill()?;
    child.wait()?;
    println!("spawned={} {}", spawned.as_micros(), found?);
    Ok(())
}

fn observe(
    c: &impl Connection,
    root: u32,
    pid: u32,
    pid_atom: u32,
    t0: Instant,
) -> Result<String, Box<dyn Error>> {
    let mut made: HashMap<u32, Duration> = HashMap::new();
    let mut mapped: HashMap<u32, Duration> = HashMap::new();
    while t0.elapsed() < Duration::from_secs(5) {
        let Some(event) = c.poll_for_event()? else {
            std::thread::sleep(Duration::from_micros(100));
            continue;
        };
        let now = t0.elapsed();
        match event {
            Event::CreateNotify(e) if e.parent == root => {
                made.insert(e.window, now);
                let id = c.generate_id()?;
                c.damage_create(id, e.window, damage::ReportLevel::RAW_RECTANGLES)?
                    .ignore_error();
                let own = ChangeWindowAttributesAux::new().event_mask(EventMask::STRUCTURE_NOTIFY);
                c.change_window_attributes(e.window, &own)?.ignore_error();
                c.flush()?;
            }
            Event::MapNotify(e) if e.event == e.window => {
                mapped.entry(e.window).or_insert(now);
            }
            Event::DamageNotify(e) => {
                let w = e.drawable;
                let of = c.get_property(false, w, pid_atom, AtomEnum::CARDINAL, 0, 1)?;
                let Ok(of) = of.reply() else { continue };
                if of.value32().and_then(|mut v| v.next()) != Some(pid) {
                    continue;
                }
                let Ok(g) = c.get_geometry(w)?.reply() else { continue };
                if g.width < 400 || g.height < 300 {
                    continue;
                }
                let image = c.get_image(ImageFormat::Z_PIXMAP, w, 20, 20, 300, 60, !0)?;
                let Ok(image) = image.reply() else { continue };
                let count = |test: fn(&u8) -> bool| {
                    image.data.chunks_exact(4).filter(|p| p[..3].iter().all(test)).count()
                };
                let (dark, light) = (count(|v| *v < 110), count(|v| *v > 150));
                if dark > 20 && light > 10_000 {
                    let at = |of: &HashMap<u32, Duration>| of.get(&w).map_or(0, Duration::as_micros);
                    return Ok(format!(
                        "made={} mapped={} text={} dark={dark} size={}x{}",
                        at(&made),
                        at(&mapped),
                        now.as_micros(),
                        g.width,
                        g.height
                    ));
                }
            }
            _ => {}
        }
    }
    Err("no text seen in 5 s".into())
}
