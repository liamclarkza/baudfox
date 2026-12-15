//! Talks to ports from a shell, for checking connections without the app.

use std::io::{self, Read as _, Write as _};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use baudfox_core::ports::{Port, available_ports};
use baudfox_core::serial;
use baudfox_core::settings::{DataBits, LineSettings, Parity, StopBits};
use baudfox_core::transfer::{self, TransferChannel, TransferFile, TransferJob, TransferOptions, TransferProtocol};
use baudfox_core::transport::{ModemStatus, Transport, TransportEvent};

const USAGE: &str = "\
Usage:
  baudfox-cli list                                     the serial ports of this computer
  baudfox-cli monitor <port> [baud] [seconds]          shows what arrives and sends what is typed
  baudfox-cli selftest <port> [--break] [--loopback]   tries control lines, rates and formats; --loopback also data,
                                                       with the port's TX wired to its RX
  baudfox-cli send <port> <protocol> <file>… [--baud n]
  baudfox-cli receive <port> <protocol> <folder> [--baud n]
Protocols: text, raw, xmodem, ymodem, zmodem";

type Failure = Box<dyn std::error::Error>;

fn main() -> ExitCode {
    let mut arguments: Vec<String> = std::env::args().skip(1).collect();
    let result = match arguments.first().map(String::as_str) {
        Some("list") => list(),
        Some("monitor") if arguments.len() >= 2 => monitor(&arguments[1..]),
        Some("selftest") if arguments.len() >= 2 => selftest(&arguments[1..]),
        Some("send" | "receive") => match take_baud(&mut arguments) {
            Ok(line) if arguments.len() >= 4 => transfer(&arguments, &line),
            Ok(_) => Err(USAGE.into()),
            Err(error) => Err(error),
        },
        _ => Err(USAGE.into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn list() -> Result<(), Failure> {
    for port in available_ports()? {
        println!("{}", port.path);
        println!("    name:     {}", port.display_name());
        if let Some(usb) = port.usb() {
            let rows = [
                ("chip", port.chip_family().map(str::to_owned)),
                ("usb id", port.usb_id()),
                ("serial", usb.serial_number.clone()),
                ("iface", usb.interface.map(|interface| interface.to_string())),
                ("socket", usb.location.clone()),
            ];
            for (name, value) in rows {
                if let Some(value) = value {
                    println!("    {:<9} {value}", format!("{name}:"));
                }
            }
        }
        println!("    identity: {}", port.identity());
    }
    Ok(())
}

fn open(port: &str, line: &LineSettings) -> Result<(Arc<dyn Transport>, Receiver<TransportEvent>), Failure> {
    let (send, events) = channel();
    let port = Port::resolve(port, &available_ports().unwrap_or_default());
    let transport = serial::open(
        &port.path,
        line,
        Arc::new(move |event| {
            let _ = send.send(event);
        }),
    )?;
    Ok((transport, events))
}

fn monitor(arguments: &[String]) -> Result<(), Failure> {
    let mut line = LineSettings::default();
    if let Some(baud) = arguments.get(1) {
        line.baud_rate = baud.parse()?;
    }
    let end = match arguments.get(2) {
        Some(seconds) => Some(Instant::now() + Duration::try_from_secs_f64(seconds.parse()?)?),
        None => None,
    };
    let (transport, events) = open(&arguments[0], &line)?;
    eprintln!("[open: {} at {}]", arguments[0], line.summary());
    let typed = transport.clone();
    thread::spawn(move || {
        let mut buffer = [0; 1024];
        while let Ok(count @ 1..) = io::stdin().read(&mut buffer) {
            typed.write(&buffer[..count]);
        }
    });
    loop {
        let wait = end.map_or(Duration::from_secs(3600), |end| end.saturating_duration_since(Instant::now()));
        match events.recv_timeout(wait) {
            Ok(TransportEvent::Data { bytes, .. }) => {
                io::stdout().write_all(&bytes)?;
                io::stdout().flush()?;
            }
            Ok(TransportEvent::Modem(status)) => eprintln!("[{}]", describe(status)),
            Ok(TransportEvent::Closed { reason }) => return Err(reason.into()),
            Err(_) if end.is_some() => break,
            Err(_) => (),
        }
    }
    transport.close();
    Ok(())
}

fn describe(status: ModemStatus) -> String {
    let ModemStatus { cts, dsr, dcd, ri, dtr, rts } = status;
    let lines = [("CTS", cts), ("DSR", dsr), ("DCD", dcd), ("RI", ri), ("DTR", dtr), ("RTS", rts)];
    lines.map(|(name, on)| format!("{name} {}", if on { "on" } else { "off" })).join(", ")
}

/// Tries everything a driver has to do. Sends nothing unless `--loopback` or `--break` is given.
fn selftest(arguments: &[String]) -> Result<(), Failure> {
    let has = |flag: &str| arguments.iter().any(|argument| argument == flag);
    let (transport, events) = open(&arguments[0], &LineSettings::default())?;
    println!("PASS  open {} at 115200 8N1", arguments[0]);
    let modem = Arc::new(Mutex::new(None));
    let received = Arc::new(Mutex::new(Vec::new()));
    let (seen, got) = (modem.clone(), received.clone());
    thread::spawn(move || {
        for event in events {
            match event {
                TransportEvent::Data { bytes, .. } => got.lock().unwrap().extend(bytes),
                TransportEvent::Modem(status) => *seen.lock().unwrap() = Some(status),
                TransportEvent::Closed { reason } => eprintln!("[closed: {reason}]"),
            }
        }
    });
    let mut failures = 0;
    let mut check = |name: &str, passed: bool, detail: &str| {
        println!(
            "{}  {name}{}{detail}",
            if passed { "PASS" } else { "FAIL" },
            if detail.is_empty() { "" } else { ": " }
        );
        failures += usize::from(!passed);
    };
    let settled = || {
        thread::sleep(Duration::from_millis(300));
        *modem.lock().unwrap()
    };
    match settled() {
        None => println!("SKIP  control lines: this port has none"),
        Some(status) => {
            check("DTR and RTS on after opening", status.dtr && status.rts, &describe(status));
            for on in [false, true] {
                let state = if on { "on" } else { "off" };
                transport.set_dtr(on);
                check(&format!("DTR {state}"), settled().is_some_and(|status| status.dtr == on), "");
                transport.set_rts(on);
                check(&format!("RTS {state}"), settled().is_some_and(|status| status.rts == on), "");
            }
        }
    }
    let formats = [9600, 250_000, 921_600, 1_000_000, 3_000_000]
        .map(|baud_rate| LineSettings { baud_rate, ..LineSettings::default() })
        .into_iter()
        .chain([LineSettings {
            data_bits: DataBits::Seven,
            parity: Parity::Even,
            stop_bits: StopBits::Two,
            ..LineSettings::default()
        }])
        .chain([LineSettings::default()]);
    for line in formats {
        let result = transport.apply(&line);
        check(&line.summary(), result.is_ok(), &result.err().map(|error| error.to_string()).unwrap_or_default());
    }
    if has("--break") {
        let start = Instant::now();
        transport.send_break(Duration::from_millis(250), false);
        // What is sent after the break waits for its end.
        let result = transport.write_blocking(b"\0", false);
        let time = start.elapsed();
        check("break of 250 ms", result.is_ok() && time >= Duration::from_millis(240), &format!("{time:.0?}"));
    }
    if has("--loopback") {
        thread::sleep(Duration::from_millis(300));
        received.lock().unwrap().clear();
        let data: Vec<u8> = (0..16 * 1024_u32).map(|n| (n * 7 % 251) as u8).collect();
        transport.write_blocking(&data, false)?;
        let end = Instant::now() + Duration::from_secs(10);
        while received.lock().unwrap().len() < data.len() && Instant::now() < end {
            thread::sleep(Duration::from_millis(20));
        }
        let received = received.lock().unwrap();
        check("16 KB there and back", *received == data, &format!("{} bytes came back", received.len()));
    }
    transport.close();
    if failures == 0 { Ok(()) } else { Err(format!("{failures} failed").into()) }
}

fn take_baud(arguments: &mut Vec<String>) -> Result<LineSettings, Failure> {
    let mut line = LineSettings::default();
    if let Some(place) = arguments.iter().position(|argument| argument == "--baud") {
        line.baud_rate = arguments.get(place + 1).ok_or(USAGE)?.parse()?;
        arguments.drain(place..place + 2);
    }
    Ok(line)
}

fn transfer(arguments: &[String], line: &LineSettings) -> Result<(), Failure> {
    let protocol: TransferProtocol = arguments[2].parse()?;
    let job = if arguments[0] == "send" {
        let files = arguments[3..].iter().map(|path| TransferFile::read(path.as_ref()));
        TransferJob::Send(files.collect::<Result<_, _>>()?)
    } else if protocol.can_receive() {
        TransferJob::Receive { folder: PathBuf::from(&arguments[3]) }
    } else {
        return Err("Text and raw files can only be sent.".into());
    };
    let (transport, events) = open(&arguments[1], line)?;
    let (writer, stopper) = (transport.clone(), transport.clone());
    let channel = TransferChannel::new(
        move |bytes| writer.write_blocking(bytes, protocol.is_paced()),
        move || stopper.cancel_pending_writes(),
    );
    let input = channel.clone();
    thread::spawn(move || {
        for event in events {
            match event {
                TransportEvent::Data { bytes, .. } => input.feed(&bytes),
                TransportEvent::Closed { reason } => input.disconnect(&reason),
                TransportEvent::Modem(_) => (),
            }
        }
    });
    let outcome = transfer::run(protocol, job, &TransferOptions::default(), &channel, &mut |progress| {
        eprint!("\r{}: {} {}   ", progress.file_name, progress.bytes, progress.status);
    });
    eprintln!();
    transport.close();
    for path in &outcome.saved {
        println!("saved {}", path.display());
    }
    for name in &outcome.skipped {
        println!("skipped {name}");
    }
    Ok(outcome.result?)
}
