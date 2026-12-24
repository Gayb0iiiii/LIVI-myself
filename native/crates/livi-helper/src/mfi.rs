// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use iap2_mfi::file::{CERTIFICATE_FILE, IDENTITY_FILE};
use iap2_mfi::{AuthCoprocessor, FileCoprocessor, NcmCoprocessor, NoCoprocessor};
use livi_helper_stack::mfi_async::SharedCoprocessor;

use crate::link::LinkPresence;

type Coprocessor = Box<dyn AuthCoprocessor + Send>;

fn endpoint_address(endpoint: &str) -> Result<SocketAddr, String> {
    let addr: SocketAddr = endpoint.trim().parse().map_err(|_| {
        "MFi endpoint must be 127.0.0.1:PORT or [::1]:PORT (literal address, nonzero port)"
            .to_string()
    })?;
    if addr.port() == 0
        || !matches!(addr.ip(), IpAddr::V4(ip) if ip == Ipv4Addr::LOCALHOST)
            && !matches!(addr.ip(), IpAddr::V6(ip) if ip == Ipv6Addr::LOCALHOST)
    {
        return Err("MFi endpoint must use 127.0.0.1 or ::1 and a nonzero port".into());
    }
    Ok(addr)
}

pub(crate) struct Provider {
    pub auth: SharedCoprocessor,
    pub wired: Arc<LinkPresence>,
    pub pinned: bool,
}

// An explicit endpoint owns the selection even when it is down. The actual
// dongle presence must remain independent so its other services still work.
pub(crate) fn provider(
    endpoint: &str,
    link: Arc<LinkPresence>,
    local: impl FnOnce() -> Option<Coprocessor>,
) -> Provider {
    if endpoint.is_empty() {
        let chip = local();
        let pinned = chip.is_some();
        return Provider {
            auth: SharedCoprocessor::new(chip.unwrap_or_else(|| Box::new(NoCoprocessor))),
            wired: if pinned { LinkPresence::always() } else { link },
            pinned,
        };
    }
    let auth = SharedCoprocessor::new(Box::new(NoCoprocessor));
    let wired = LinkPresence::new();
    match endpoint_address(endpoint) {
        Ok(addr) => {
            tokio::spawn(wait_for_endpoint(addr, auth.clone(), wired.clone()));
        }
        Err(error) => eprintln!("[helper] {error}. CarPlay authentication unavailable"),
    }
    Provider {
        auth,
        wired,
        pinned: true,
    }
}

// On cold boot the local service may start later than the helper. Keep USB
// negotiation on hold, without blocking the helper or probing other devices.
async fn wait_for_endpoint(addr: SocketAddr, auth: SharedCoprocessor, wired: Arc<LinkPresence>) {
    let mut retry = Duration::from_secs(1);
    loop {
        let result = tokio::task::spawn_blocking(move || {
            let mut chip = NcmCoprocessor::new(&addr.to_string());
            chip.protocol_major().map(|major| (major, chip))
        })
        .await;
        match result {
            Ok(Ok((major @ (2 | 3), chip))) => {
                auth.replace(Box::new(chip));
                wired.set_present(true);
                println!("[helper] MFi endpoint {addr} ready (protocol {major})");
                return;
            }
            Ok(Ok((major, _))) => {
                eprintln!(
                    "[helper] MFi endpoint {addr} returned unsupported protocol major {major}"
                );
                return;
            }
            Ok(Err(e)) => {
                if retry == Duration::from_secs(1) {
                    eprintln!("[helper] waiting for configured MFi endpoint {addr}: {e}");
                }
            }
            Err(e) => {
                eprintln!("[helper] MFi endpoint task stopped: {e}");
                return;
            }
        }
        tokio::time::sleep(retry).await;
        retry = (retry * 2).min(Duration::from_secs(15));
    }
}

pub fn open_in(dir: &Path) -> Option<FileCoprocessor> {
    if !dir.join(CERTIFICATE_FILE).exists() && !dir.join(IDENTITY_FILE).exists() {
        return None;
    }
    match FileCoprocessor::open(dir) {
        Ok(files) => {
            println!("[helper] MFi from the imported files in {}", dir.display());
            Some(files)
        }
        Err(e) => {
            println!(
                "[helper] MFi files in {} are not usable: {e}",
                dir.display()
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn only_explicit_loopback_addresses_with_a_port_are_allowed() {
        for endpoint in ["127.0.0.1:15000", "[::1]:5000"] {
            assert!(endpoint_address(endpoint).is_ok(), "{endpoint}");
        }
        for endpoint in [
            "",
            " ",
            "localhost:5000",
            "127.0.0.1:0",
            "127.0.0.2:5000",
            "192.168.50.100:5000",
            "0.0.0.0:5000",
            "[::]:5000",
            "[::ffff:127.0.0.1]:5000",
            "http://127.0.0.1:5000",
            "127.0.0.1",
        ] {
            assert!(endpoint_address(endpoint).is_err(), "{endpoint}");
        }
    }

    #[test]
    fn an_unconfigured_endpoint_keeps_existing_provider_selection() {
        let called = Cell::new(false);
        let link = LinkPresence::new();
        let selected = provider("", link.clone(), || {
            called.set(true);
            None
        });
        assert!(called.get());
        assert!(!selected.pinned);
        assert!(Arc::ptr_eq(&link, &selected.wired));
        let local = provider("", link, || Some(Box::new(NoCoprocessor)));
        assert!(local.pinned && local.wired.is_present());
    }

    #[tokio::test]
    async fn an_invalid_or_unavailable_endpoint_never_falls_back() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = listener.local_addr().unwrap().to_string();
        drop(listener);
        for endpoint in ["localhost:5000", &endpoint] {
            let selected = provider(endpoint, LinkPresence::always(), || {
                panic!("must not select another identity")
            });
            assert!(selected.pinned);
            assert!(!selected.wired.is_present());
        }
    }

    fn protocol_peer(major: u8) -> (String, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = listener.local_addr().unwrap().to_string();
        let task = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(std::time::Duration::from_secs(2)))
                .unwrap();
            let mut request = [0];
            socket.read_exact(&mut request).unwrap();
            assert_eq!(request, [iap2_mfi::server::OP_PROTOCOL_MAJOR]);
            socket
                .write_all(&[iap2_mfi::server::STATUS_OK, 0, 1, major])
                .unwrap();
        });
        (endpoint, task)
    }

    #[tokio::test]
    async fn availability_checks_protocol_without_requesting_identity_or_signatures() {
        use livi_helper_stack::AsyncAuth;
        for major in [2, 3] {
            let (endpoint, peer) = protocol_peer(major);
            let mut selected = provider(&endpoint, LinkPresence::new(), || {
                panic!("explicit endpoint takes precedence")
            });
            tokio::time::timeout(Duration::from_secs(5), selected.wired.wait_until(true))
                .await
                .unwrap();
            peer.join().unwrap();
            assert!(selected.pinned);
            assert_eq!(selected.auth.protocol_major().await.unwrap(), major);
        }
    }

    #[tokio::test]
    async fn an_unknown_protocol_keeps_wired_sessions_blocked() {
        let (endpoint, peer) = protocol_peer(4);
        let wired = LinkPresence::new();
        let auth = SharedCoprocessor::new(Box::new(NoCoprocessor));
        tokio::time::timeout(
            Duration::from_secs(5),
            wait_for_endpoint(endpoint.parse().unwrap(), auth, wired.clone()),
        )
        .await
        .unwrap();
        peer.join().unwrap();
        assert!(!wired.is_present());
    }

    #[tokio::test]
    async fn wired_recovers_when_the_service_becomes_ready_after_startup() {
        use std::sync::mpsc;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = listener.local_addr().unwrap().to_string();
        let (attempted, first) = tokio::sync::oneshot::channel();
        let (resume, hold) = mpsc::channel();
        let peer = std::thread::spawn(move || {
            // Reject both the initial request and the network client's own retry.
            for _ in 0..2 {
                let (mut socket, _) = listener.accept().unwrap();
                socket.read_exact(&mut [0]).unwrap();
            }
            attempted.send(()).unwrap();
            hold.recv_timeout(Duration::from_secs(5)).unwrap();
            let (mut socket, _) = listener.accept().unwrap();
            socket.read_exact(&mut [0]).unwrap();
            socket
                .write_all(&[iap2_mfi::server::STATUS_OK, 0, 1, 3])
                .unwrap();
        });
        let selected = provider(&endpoint, LinkPresence::always(), || {
            panic!("must not fall back")
        });
        tokio::time::timeout(Duration::from_secs(5), first)
            .await
            .unwrap()
            .unwrap();
        assert!(!selected.wired.is_present());
        resume.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), selected.wired.wait_until(true))
            .await
            .unwrap();
        peer.join().unwrap();
    }

    #[test]
    fn an_empty_folder_leaves_the_chip_in_charge() {
        let dir = std::env::temp_dir().join(format!("livi-helper-mfi-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(open_in(&dir).is_none());
        std::fs::write(dir.join(IDENTITY_FILE), b"broken").unwrap();
        assert!(open_in(&dir).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
