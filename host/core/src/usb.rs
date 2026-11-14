//! Real hardware transports (feature `hardware`): USB CDC control link and the HID
//! orientation stream. Both sit behind traits (`Connector`, `ImuSource`) so the
//! simulator path never touches them.

use crate::daemon::{BoxedStream, Connector};
use glasses_proto::ImuSample;
use std::future::Future;
use std::io::{Read, Write};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

/// Finds the control CDC port by USB VID/PID and bridges the blocking serial port
/// onto an async stream.
pub struct UsbConnector {
    pub vid: u16,
    pub pid: u16,
}

pub fn find_port(vid: u16, pid: u16) -> Option<String> {
    serialport::available_ports().ok()?.into_iter().find_map(|p| match p.port_type {
        serialport::SerialPortType::UsbPort(u) if u.vid == vid && u.pid == pid => Some(p.port_name),
        _ => None,
    })
}

impl Connector for UsbConnector {
    fn connect(&self) -> Pin<Box<dyn Future<Output = std::io::Result<BoxedStream>> + Send + '_>> {
        Box::pin(async move {
            let name = find_port(self.vid, self.pid).ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, format!("no USB device {:04x}:{:04x}", self.vid, self.pid)))?;
            let port = serialport::new(&name, 115_200).timeout(Duration::from_millis(50)).open().map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))?;
            let mut wport = port.try_clone().map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))?;
            let mut rport = port;
            info!(port = %name, "opened glasses control port");

            let (a, b) = tokio::io::duplex(16 * 1024);
            let (mut b_rd, mut b_wr) = tokio::io::split(b);
            let rt = tokio::runtime::Handle::current();
            let closed = Arc::new(AtomicBool::new(false));

            // serial -> stream (ends on any serial error: that is the unplug signal)
            let (c1, rt1) = (closed.clone(), rt.clone());
            std::thread::spawn(move || {
                let mut buf = [0u8; 512];
                while !c1.load(Ordering::SeqCst) {
                    match rport.read(&mut buf) {
                        Ok(0) => {}
                        Ok(n) => {
                            if rt1.block_on(b_wr.write_all(&buf[..n])).is_err() {
                                break;
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
                        Err(e) => {
                            debug!(error = %e, "serial read ended");
                            break;
                        }
                    }
                }
                // dropping b_wr gives the client EOF -> Disconnected
            });
            // stream -> serial
            std::thread::spawn(move || {
                let mut buf = [0u8; 512];
                loop {
                    match rt.block_on(b_rd.read(&mut buf)) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if wport.write_all(&buf[..n]).is_err() {
                                break;
                            }
                        }
                    }
                }
                closed.store(true, Ordering::SeqCst);
            });
            Ok(Box::new(a) as BoxedStream)
        })
    }
}

/// Orientation reports (HID, spec §7). Runs on a thread; hidapi is blocking.
pub struct HidImuSource {
    pub vid: u16,
    pub pid: u16,
}

impl HidImuSource {
    /// Stream samples until the device goes away; the caller restarts it on reconnect.
    pub fn run(self, out: mpsc::UnboundedSender<ImuSample>) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            let api = match hidapi::HidApi::new() {
                Ok(a) => a,
                Err(e) => return warn!(error = %e, "HID unavailable"),
            };
            // vendor usage page 0xFF00 = the orientation interface (CDC has no HID)
            let Some(info) = api.device_list().find(|d| d.vendor_id() == self.vid && d.product_id() == self.pid && d.usage_page() == 0xFF00) else {
                return debug!("no HID orientation interface found");
            };
            let dev = match info.open_device(&api) {
                Ok(d) => d,
                Err(e) => return warn!(error = %e, "cannot open HID orientation interface"),
            };
            let mut buf = [0u8; 32];
            loop {
                match dev.read_timeout(&mut buf, 100) {
                    Ok(0) => {
                        if out.is_closed() {
                            break;
                        }
                    }
                    Ok(n) => {
                        // some OSes strip the report ID: normalise to 13 bytes
                        let mut r = [0u8; 13];
                        if n == 13 && buf[0] == 1 {
                            r.copy_from_slice(&buf[..13]);
                        } else if n == 12 {
                            r[0] = 1;
                            r[1..].copy_from_slice(&buf[..12]);
                        } else {
                            continue;
                        }
                        if let Ok(s) = ImuSample::decode_report(&r) {
                            if out.send(s).is_err() {
                                break;
                            }
                        }
                    }
                    Err(e) => {
                        debug!(error = %e, "HID read ended");
                        break;
                    }
                }
            }
        })
    }
}
