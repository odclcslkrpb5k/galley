//! Throwaway (stage 2): wheel PROGRAM ARGS... maximises the program's window, turns the wheel 20
//! steps and prints the microseconds from each step to the window's first damage of any height.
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
        xtest::ConnectionExt as _,
    },
};

type Failure = Box<dyn Error>;

fn main() -> Result<(), Failure> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (c, screen) = x11rb::connect(None)?;
    let root = c.setup().roots[screen].root;
    c.damage_query_version(1, 1)?.reply()?;
    c.xtest_get_version(2, 2)?.reply()?;
    let on_root = ChangeWindowAttributesAux::new().event_mask(EventMask::SUBSTRUCTURE_NOTIFY);
    c.change_window_attributes(root, &on_root)?.check()?;
    let mut child = Command::new(&args[0]).args(&args[1..]).spawn()?;
    let result = find(&c, child.id()).and_then(|w| wheel(&c, root, w));
    child.kill()?;
    child.wait()?;
    println!("{}", result?);
    Ok(())
}

fn atom(c: &impl Connection, name: &str) -> Result<u32, Failure> {
    Ok(c.intern_atom(false, name.as_bytes())?.reply()?.atom)
}

/// The program's large window, once something is drawn in it.
fn find(c: &impl Connection, pid: u32) -> Result<u32, Failure> {
    let pid_atom = atom(c, "_NET_WM_PID")?;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        match c.poll_for_event()? {
            Some(Event::CreateNotify(e)) => {
                let id = c.generate_id()?;
                let level = damage::ReportLevel::RAW_RECTANGLES;
                c.damage_create(id, e.window, level)?.ignore_error();
                c.flush()?;
            }
            Some(Event::DamageNotify(e)) => {
                let w = e.drawable;
                let of = c.get_property(false, w, pid_atom, AtomEnum::CARDINAL, 0, 1)?;
                let Ok(of) = of.reply() else { continue };
                let is_ours = of.value32().and_then(|mut v| v.next()) == Some(pid);
                if is_ours && e.area.height > 300 {
                    return Ok(w);
                }
            }
            Some(_) => {}
            None => sleep(Duration::from_micros(200)),
        }
    }
    Err("no window seen in 5 s".into())
}

fn wheel(c: &impl Connection, root: u32, w: u32) -> Result<String, Failure> {
    let state = atom(c, "_NET_WM_STATE")?;
    let across = atom(c, "_NET_WM_STATE_MAXIMIZED_HORZ")?;
    let down = atom(c, "_NET_WM_STATE_MAXIMIZED_VERT")?;
    sleep(Duration::from_millis(500));
    let ask = ClientMessageEvent::new(32, w, state, [1, across, down, 1, 0]);
    let to = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
    c.send_event(false, root, to, ask)?.check()?;
    let was = c.query_pointer(root)?.reply()?;
    c.warp_pointer(0u32, root, 0, 0, 0, 0, 900, 500)?.check()?;
    sleep(Duration::from_secs(2));
    let size = c.get_geometry(w)?.reply()?;
    let mut took = Vec::new();
    for step in 0..20u64 {
        while c.poll_for_event()?.is_some() {}
        let start = Instant::now();
        c.xtest_fake_input(4, 5, 0, 0u32, 0, 0, 0)?.ignore_error();
        c.xtest_fake_input(5, 5, 0, 0u32, 0, 0, 0)?.ignore_error();
        c.flush()?;
        while start.elapsed() < Duration::from_secs(1) {
            match c.poll_for_event()? {
                Some(Event::DamageNotify(e)) if e.drawable == w && e.area.height > 300 => {
                    took.push(start.elapsed().as_micros().to_string());
                    break;
                }
                Some(_) => {}
                None => sleep(Duration::from_micros(50)),
            }
        }
        // Not in step with the screen's refresh.
        sleep(Duration::from_micros(140_000 + step * 1_700));
    }
    c.warp_pointer(0u32, root, 0, 0, 0, 0, was.root_x, was.root_y)?.check()?;
    Ok(format!("size={}x{} steps={}", size.width, size.height, took.join(",")))
}
