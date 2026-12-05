//! qtach: command-line access to the JBL Quantum 650 Wireless.

use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand};
use qtach_core::commands::{self, Sidetone};
use qtach_core::config::Curves;
use qtach_core::device::{self, Headset, Listener, State};
use qtach_core::eq;
use qtach_core::protocol::{hex, Frame};

#[derive(Parser)]
#[command(name = "qtach", version, about = "JBL Quantum 650 Wireless control")]
struct Cli {
    /// Debug logging (every frame).
    #[arg(short, long, global = true)]
    verbose: bool,
    /// Don't send the 1 Hz keepalive.
    #[arg(long, global = true)]
    no_keepalive: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Print battery percent.
    Battery,
    /// Name, serial, battery, Game/Chat wheel, sidetone, mic.
    Info,
    /// Read sidetone, or set it: off, low, medium, high.
    Sidetone { level: Option<String> },
    /// Show the EQ, or set a preset (flat, bass-boost), a saved curve, or 10 whole-dB gains
    /// for 31 62 125 250 500 1k 2k 4k 8k 16k (-12..+12), e.g. `qtach eq -- -2 0 0 0 0 0 0 3 3 0`.
    Eq {
        #[arg(allow_hyphen_values = true)]
        curve: Vec<String>,
        /// Name for a custom curve (default QTACH, at most 10 characters).
        #[arg(long)]
        name: Option<String>,
    },
    /// Raw GET of any command, e.g. `qtach get 0x000d`.
    Get { cmd: String },
    /// Print every message the headset sends.
    Monitor,
}

fn parse_cmd(s: &str) -> Result<u16, String> {
    let r = match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(h) => u16::from_str_radix(h, 16),
        None => s.parse(),
    };
    r.map_err(|_| format!("not a command number: {s}"))
}

fn connect(cli: &Cli) -> Result<Headset, String> {
    let hs = Headset::new(device::Config {
        keepalive_interval: if cli.no_keepalive { Duration::ZERO } else { Duration::from_secs(1) },
        supervise: false,
        ..Default::default()
    });
    hs.start();
    if !hs.wait_for_dongle(Duration::from_secs(3)) {
        return Err("JBL Quantum 650 (dongle 0ecb:2125 or USB-C cable 0ecb:2126) not found, or no permission \
                    (install packaging/70-jbl-quantum.rules)."
            .into());
    }
    Ok(hs)
}

fn device_err(e: device::Error) -> String {
    match e {
        device::Error::Timeout(m) => format!("{m}. Is the headset switched on?"),
        other => other.to_string(),
    }
}

/// What `qtach eq ARGS` asks for, checked before anything is sent.
fn eq_target(curve: &[String], name: Option<&str>) -> Result<Option<eq::Eq>, String> {
    if curve.is_empty() {
        return Ok(None);
    }
    if curve.len() == 1 {
        if let Some(p) = eq::preset(&curve[0]) {
            return Ok(Some(p));
        }
        if let Some(c) = Curves::load().get(&curve[0]) {
            return eq::custom(&c.gains, &c.name).map(Some).map_err(|e| e.0);
        }
    }
    if curve.len() == eq::FREQUENCIES.len() {
        let gains: Result<Vec<i32>, _> = curve.iter().map(|g| g.parse::<i32>()).collect();
        let gains = gains.map_err(|_| "gains must be whole dB".to_string())?;
        return eq::custom(&gains, name.unwrap_or(eq::CUSTOM_NAME)).map(Some).map_err(|e| e.0);
    }
    let bands: Vec<String> = eq::FREQUENCIES
        .iter()
        .map(|f| if *f >= 1000.0 { format!("{}k", f / 1000.0) } else { f.to_string() })
        .collect();
    Err(format!(
        "give a preset (flat, bass-boost), a saved curve, or {} whole-dB gains for {} ({:+}..{:+})",
        eq::FREQUENCIES.len(),
        bands.join(" "),
        eq::GAIN_MIN,
        eq::GAIN_MAX
    ))
}

fn run(cli: &Cli) -> Result<(), String> {
    match &cli.cmd {
        Cmd::Battery => {
            let hs = connect(cli)?;
            let d = hs.get(commands::BATTERY).map_err(device_err)?;
            let (p, c) = commands::decode_battery(&d).unwrap_or((0, false));
            println!("{}", commands::describe_battery(p, c));
        }
        Cmd::Info => {
            let hs = connect(cli)?;
            let rows: [(u16, &str); 7] = [
                (commands::DEVICE_NAME, "Product name"),
                (commands::SERIAL, "Serial number"),
                (commands::BATTERY, "Battery level"),
                (commands::GAME_CHAT, "Game/Chat wheel (0 Game .. 100 Chat)"),
                (commands::SIDETONE, "Sidetone"),
                (commands::MIC_PRESENT, "Mic"),
                (commands::MIC_MUTED, "Mic mute"),
            ];
            for (cmd, label) in rows {
                let value = match hs.get(cmd) {
                    Ok(d) if cmd == commands::GAME_CHAT => commands::decode_game_chat(&d)
                        .map(|p| format!("{p}  ({})", commands::describe_game_chat(p)))
                        .unwrap_or_default(),
                    Ok(d) => commands::describe(cmd, &d).map(|(_, v)| v).unwrap_or_else(|| hex(&d)),
                    Err(e) => format!("({e})"),
                };
                println!("{label:<38} {value}");
            }
        }
        Cmd::Sidetone { level } => {
            let level = level
                .as_deref()
                .map(|l| Sidetone::parse(l).ok_or_else(|| format!("sidetone: {l}? use off, low, medium or high")))
                .transpose()?;
            let hs = connect(cli)?;
            if let Some(l) = level {
                hs.set_sidetone(l).map_err(device_err)?;
            }
            println!("{}", commands::describe_sidetone(&hs.get(commands::SIDETONE).map_err(device_err)?));
        }
        Cmd::Eq { curve, name } => {
            let target = eq_target(curve, name.as_deref()).map_err(|e| format!("qtach eq: {e}"))?;
            let hs = connect(cli)?;
            if let Some(t) = target {
                hs.set_eq(&t).map_err(device_err)?;
            }
            println!("{}", eq::describe(&hs.read_eq().map_err(device_err)?));
        }
        Cmd::Get { cmd } => {
            let cmd = parse_cmd(cmd)?;
            let hs = connect(cli)?;
            let d = hs.get(cmd).map_err(device_err)?;
            match commands::describe(cmd, &d) {
                Some((_, v)) => println!("{}   -> {v}", hex(&d)),
                None => println!("{}", hex(&d)),
            }
        }
        Cmd::Monitor => {
            struct Printer;
            impl Listener for Printer {
                fn on_frame(&self, f: &Frame) {
                    let name = f.cmd.and_then(|c| commands::describe(c, &f.data)).map(|(n, _)| format!("  [{n}]"));
                    println!("{} {f}{}", now(), name.unwrap_or_default());
                }
                fn on_state(&self, s: State) {
                    println!("{} -- {}", now(), s.label());
                }
            }
            let hs = Headset::new(device::Config {
                keepalive_interval: if cli.no_keepalive { Duration::ZERO } else { Duration::from_secs(1) },
                supervise: false,
                ..Default::default()
            });
            hs.add_listener(std::sync::Arc::new(Printer));
            hs.start();
            loop {
                std::thread::park();
            }
        }
    }
    Ok(())
}

/// HH:MM:SS, local time.
fn now() -> String {
    // SAFETY: time() and localtime_r() with valid pointers.
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        format!("{:02}:{:02}:{:02}", tm.tm_hour, tm.tm_min, tm.tm_sec)
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    env_logger::Builder::new()
        .filter_level(if cli.verbose { log::LevelFilter::Debug } else { log::LevelFilter::Warn })
        .format_timestamp(None)
        .init();
    match run(&cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn eq_arguments() {
        assert_eq!(eq_target(&[], None).unwrap(), None);
        assert_eq!(eq_target(&args(&["bass-boost"]), None).unwrap(), Some(eq::bass_boost()));
        let c = eq_target(&args(&["-2", "0", "0", "0", "0", "0", "0", "3", "3", "0"]), Some("test")).unwrap().unwrap();
        assert_eq!((c.name.as_str(), c.int_gains()[0]), ("TEST", -2));
        assert!(eq_target(&args(&["13", "0", "0", "0", "0", "0", "0", "0", "0", "0"]), None).is_err());
        assert!(eq_target(&args(&["1.5", "0", "0", "0", "0", "0", "0", "0", "0", "0"]), None).is_err());
        assert!(eq_target(&args(&["1", "2"]), None).is_err());
    }

    #[test]
    fn command_numbers() {
        assert_eq!(parse_cmd("0x000d"), Ok(13));
        assert_eq!(parse_cmd("35"), Ok(35));
        assert!(parse_cmd("zz").is_err());
    }
}
