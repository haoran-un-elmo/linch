//! Wallpaper marking: gives each workspace's desktop a solid-colour wallpaper
//! in its workspace colour, for machines where the accent is not shown.

use crate::colour;
use crate::state::State;
use crate::winsys::WinSys;
use anyhow::{anyhow, Result};
use std::collections::HashSet;
use std::path::Path;

const SIZE: u32 = 8;
const HEADER: usize = 54;

/// An 8x8 24-bit uncompressed BMP filled with `rgb` (0xRRGGBB).
pub fn bmp(rgb: u32) -> Vec<u8> {
    // 24-bit rows are 24 bytes, already a multiple of 4: no row padding.
    let pixels = (SIZE * SIZE * 3) as usize;
    let mut b = Vec::with_capacity(HEADER + pixels);
    b.extend_from_slice(b"BM");
    b.extend_from_slice(&((HEADER + pixels) as u32).to_le_bytes());
    b.extend_from_slice(&[0; 4]);
    b.extend_from_slice(&(HEADER as u32).to_le_bytes());
    b.extend_from_slice(&40u32.to_le_bytes()); // BITMAPINFOHEADER size
    b.extend_from_slice(&SIZE.to_le_bytes());
    b.extend_from_slice(&SIZE.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes()); // planes
    b.extend_from_slice(&24u16.to_le_bytes());
    b.extend_from_slice(&[0; 4]); // BI_RGB
    b.extend_from_slice(&(pixels as u32).to_le_bytes());
    b.extend_from_slice(&[0; 16]); // resolution, palette
    let bgr = [rgb as u8, (rgb >> 8) as u8, (rgb >> 16) as u8];
    for _ in 0..SIZE * SIZE {
        b.extend_from_slice(&bgr);
    }
    b
}

/// Sets the wallpaper of every coloured workspace's desktop to a solid image
/// in `dir`, once per `(desktop guid, light mode)` recorded in `done`. Tries
/// every desktop; returns the first error afterwards.
pub fn ensure(state: &State, ws: &impl WinSys, dir: &Path, done: &mut HashSet<(String, bool)>) -> Result<()> {
    let light = ws.light_mode();
    let desktops = ws.desktops()?;
    let mut first_err = None;
    for w in &state.workspaces {
        let (Some(c), Some(guid)) = (colour::of(w), w.desktop_guid.as_deref()) else { continue };
        let key = (guid.to_string(), light);
        if done.contains(&key) || !desktops.iter().any(|d| d.guid == guid) {
            continue;
        }
        let file = dir.join(format!("{}-{}.bmp", c.name, if light { "light" } else { "dark" }));
        let result = write_if_missing(&file, c.value(light))
            .and_then(|()| ws.set_wallpaper(guid, &file.to_string_lossy()));
        match result {
            Ok(()) => {
                done.insert(key);
            }
            Err(e) => {
                first_err.get_or_insert(e);
            }
        }
    }
    first_err.map_or(Ok(()), |e| Err(anyhow!("wallpaper: {e:#}")))
}

fn write_if_missing(file: &Path, rgb: u32) -> Result<()> {
    if file.exists() {
        return Ok(());
    }
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(file, bmp(rgb))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{NameSource, Status, Workspace};
    use crate::winsys::fake::FakeWinSys;
    use chrono::Utc;

    fn ws(id: &str, colour: Option<&str>, guid: Option<&str>) -> Workspace {
        Workspace {
            id: id.into(),
            name: id.into(),
            name_source: NameSource::Hook,
            project: "p".into(),
            session_name: None,
            status: Status::Live,
            desktop_guid: guid.map(Into::into),
            distro: "D".into(),
            shell: Default::default(),
            cwd: "/c".into(),
            git: None,
            claude_session_id: None,
            wt_session: None,
            terminal_hwnd: None,
            chrome_hwnd: None,
            urls: vec![],
            tags: vec![],
            last_active: Utc::now(),
            closed_at: None,
            color: colour.map(Into::into),
        }
    }

    fn state(w: Vec<Workspace>) -> State {
        State { workspaces: w, ..State::default() }
    }

    fn le32(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
    }

    #[test]
    fn bmp_is_a_solid_8x8_24bit_image() {
        let b = bmp(0x112233);
        assert_eq!(&b[..2], b"BM");
        assert_eq!(b.len(), 54 + 8 * 8 * 3);
        assert_eq!(le32(&b, 2) as usize, b.len());
        assert_eq!((le32(&b, 18), le32(&b, 22)), (8, 8));
        assert_eq!(u16::from_le_bytes([b[28], b[29]]), 24);
        assert!(b[54..].chunks(3).all(|p| p == [0x33, 0x22, 0x11]));
    }

    #[test]
    fn ensure_sets_each_coloured_desktop_once() {
        let f = FakeWinSys::new();
        let (d1, d2) = (f.add_desktop("a"), f.add_desktop("b"));
        let s = state(vec![ws("1", Some("teal"), Some(&d1)), ws("2", Some("red"), Some(&d2)), ws("3", None, Some(&d1))]);
        let dir = tempfile::tempdir().unwrap();
        let mut done = HashSet::new();
        ensure(&s, &f, dir.path(), &mut done).unwrap();
        ensure(&s, &f, dir.path(), &mut done).unwrap();
        let sets = f.wallpapers();
        assert_eq!(sets.len(), 2);
        let teal = dir.path().join("teal-dark.bmp");
        assert_eq!(sets[0], (d1, teal.to_string_lossy().into_owned()));
        assert_eq!(std::fs::read(&teal).unwrap(), bmp(colour::by_name("teal").unwrap().dark));
        assert!(sets[1].1.ends_with("red-dark.bmp"));
    }

    #[test]
    fn ensure_resets_on_mode_change() {
        let f = FakeWinSys::new();
        let d = f.add_desktop("a");
        let s = state(vec![ws("1", Some("teal"), Some(&d))]);
        let dir = tempfile::tempdir().unwrap();
        let mut done = HashSet::new();
        ensure(&s, &f, dir.path(), &mut done).unwrap();
        f.set_light_mode(true);
        ensure(&s, &f, dir.path(), &mut done).unwrap();
        let sets = f.wallpapers();
        assert_eq!(sets.len(), 2);
        assert!(sets[1].1.ends_with("teal-light.bmp"));
        assert_eq!(
            std::fs::read(dir.path().join("teal-light.bmp")).unwrap(),
            bmp(colour::by_name("teal").unwrap().light)
        );
    }

    #[test]
    fn ensure_skips_workspaces_without_a_desktop() {
        let f = FakeWinSys::new();
        let s = state(vec![ws("1", Some("teal"), None), ws("2", Some("red"), Some("gone"))]);
        let dir = tempfile::tempdir().unwrap();
        let mut done = HashSet::new();
        ensure(&s, &f, dir.path(), &mut done).unwrap();
        assert_eq!(f.wallpapers(), vec![]);
        assert!(done.is_empty());
    }

    #[test]
    fn ensure_tries_every_desktop_and_returns_the_first_error() {
        let f = FakeWinSys::new();
        let d = f.add_desktop("a");
        let s = state(vec![ws("1", Some("teal"), Some(&d))]);
        // A file where the directory should be makes the write fail.
        let dir = tempfile::tempdir().unwrap();
        let blocked = dir.path().join("w");
        std::fs::write(&blocked, b"x").unwrap();
        let mut done = HashSet::new();
        assert!(ensure(&s, &f, &blocked, &mut done).is_err());
        assert!(done.is_empty());
        assert_eq!(f.wallpapers(), vec![]);
    }
}
