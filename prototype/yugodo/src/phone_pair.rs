//! Pairing an iPhone face tracker without typing an IP address.
//!
//! Neither iFacialMocap nor Facemotion3d has a URL scheme or QR pairing
//! (checked 2026-12-03: App Store pages, ifacialmocap.com/for-developer,
//! ifacialmocap.com/q-a, facemotion3d.net/english/for-developer; see
//! docs/LOG/2026-12-03_iphone-qr-pairing.md). So pairing is two halves:
//!
//! * the QR code opens iFacialMocap's App Store page on the phone (install,
//!   or "Open" when it is installed);
//! * the face card's iPhone source with no IP typed finds the phone by
//!   itself ([`crate::tracking::FaceSource::Phone`] with `None`): the
//!   handshake goes to the local network's broadcast addresses and the first
//!   phone that answers with face data is used.
//!
//! This PC's address is shown as well, large, for when the app has to be
//! told where to send (its own "destination IP" setting).

use std::net::Ipv4Addr;

use serde_json::{Value, json};

/// iFacialMocap on the App Store (the id of
/// <https://apps.apple.com/us/app/ifacialmocap/id1489470545>, without the
/// country so every storefront opens it).
pub const IFACIALMOCAP_APP_STORE: &str = "https://apps.apple.com/app/id1489470545";

/// What the QR code says.
pub fn qr_text() -> &'static str {
    IFACIALMOCAP_APP_STORE
}

/// A QR code as dark (true) and light modules, row by row, without the
/// quiet zone.
#[derive(Clone, Debug, PartialEq)]
pub struct Qr {
    pub size: usize,
    pub modules: Vec<bool>,
}

impl Qr {
    pub fn encode(text: &str) -> Qr {
        let code = qrcodegen::QrCode::encode_text(text, qrcodegen::QrCodeEcc::Medium)
            .expect("a short URL always fits in a QR code");
        let size = code.size() as usize;
        let mut modules = Vec::with_capacity(size * size);
        for y in 0..size as i32 {
            for x in 0..size as i32 {
                modules.push(code.get_module(x, y));
            }
        }
        Qr { size, modules }
    }

    pub fn dark(&self, x: usize, y: usize) -> bool {
        x < self.size && y < self.size && self.modules[y * self.size + x]
    }

    /// Black on white with the standard 4-module quiet zone, `scale` pixels
    /// per module: RGBA bytes and the side length.
    pub fn pixels(&self, scale: usize) -> (Vec<u8>, usize) {
        let side = (self.size + 8) * scale;
        let mut rgba = vec![255u8; side * side * 4];
        for py in 0..side {
            for px in 0..side {
                let (mx, my) = (px / scale, py / scale);
                if mx >= 4 && my >= 4 && self.dark(mx - 4, my - 4) {
                    let i = (py * side + px) * 4;
                    rgba[i..i + 3].fill(0);
                }
            }
        }
        (rgba, side)
    }

    /// An SVG picture (quiet zone included), one unit per module.
    pub fn svg(&self) -> String {
        let side = self.size + 8;
        let mut path = String::new();
        // One rectangle per run of dark modules in a row.
        for y in 0..self.size {
            let mut x = 0;
            while x < self.size {
                if !self.dark(x, y) {
                    x += 1;
                    continue;
                }
                let start = x;
                while x < self.size && self.dark(x, y) {
                    x += 1;
                }
                path.push_str(&format!("M{},{}h{}v1h-{}z", start + 4, y + 4, x - start, x - start));
            }
        }
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {side} {side}\" shape-rendering=\"crispEdges\">\
             <rect width=\"{side}\" height=\"{side}\" fill=\"#fff\"/><path d=\"{path}\" fill=\"#000\"/></svg>"
        )
    }
}

/// The address the phone should send to, when the app needs it typed:
/// this PC's address on the phone's network (once a phone is known).
pub fn pc_address(phone: Option<Ipv4Addr>) -> Option<Ipv4Addr> {
    crate::tracking::address_for_phone(&crate::tracking::lan_networks(), phone)
}

/// Everything an AI (or a page) needs to show the pairing screen.
pub fn info(phone: Option<Ipv4Addr>) -> Value {
    let qr = Qr::encode(qr_text());
    let addresses: Vec<String> = crate::tracking::lan_addresses().iter().map(|ip| ip.to_string()).collect();
    json!({
        "app": "iFacialMocap",
        "qr_text": qr_text(),
        "qr_svg": qr.svg(),
        "qr_svg_url": "/api/window/tracking/iphone/qr.svg",
        "pc_address": pc_address(phone).map(|ip| ip.to_string()),
        "pc_addresses": addresses,
        "port": crate::tracking::PHONE_PORT,
        "url_scheme": false,
        "user_steps": [
            "Scan the QR code with the iPhone camera: it opens iFacialMocap in the App Store (install it, or tap Open).",
            "Keep the iPhone on the same Wi-Fi as this PC and allow Local Network access when iOS asks.",
            "Open iFacialMocap and leave it on its main screen: this PC finds the phone by itself.",
            "When Windows Firewall asks about Yugodo, allow it on private networks.",
            "If nothing connects in 10 s, type the PC address shown here into the app's destination IP setting.",
        ],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_code_holds_the_app_store_link() {
        let qr = Qr::encode(qr_text());
        // 38 bytes at ECC M: version 3, 29 x 29 modules.
        assert_eq!(qr.size, 29);
        // The three finder patterns: dark corners, light separator.
        for (x, y) in [(0, 0), (qr.size - 1, 0), (0, qr.size - 1)] {
            assert!(qr.dark(x, y));
        }
        assert!(!qr.dark(7, 7));
        let (rgba, side) = qr.pixels(4);
        assert_eq!(side, (29 + 8) * 4);
        assert_eq!(&rgba[0..4], &[255, 255, 255, 255], "quiet zone is white");
        let first_module = (16 * side + 16) * 4;
        assert_eq!(&rgba[first_module..first_module + 3], &[0, 0, 0]);
        assert!(qr.svg().starts_with("<svg") && qr.svg().contains("M4,4h7v1h-7z"));
        assert_eq!(info(None)["qr_text"], IFACIALMOCAP_APP_STORE);
    }
}
