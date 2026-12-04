use crate::wallpaper::{Asset, CoverState};
use std::io::{self, Write};

/// The client supplies the two digests it actually has on disk. The response describes one
/// consistent cover, followed by just the assets that changed (poster first).
pub(super) struct Request<'a> {
    poster: &'a str,
    motion: &'a str,
}

impl<'a> Request<'a> {
    pub(super) fn parse(line: &'a [u8]) -> Option<Self> {
        let line = std::str::from_utf8(line).ok()?;
        let (poster, motion) = line
            .strip_prefix("FLASHLINK_COVER/1 ")?
            .strip_suffix('\n')?
            .split_once(' ')?;
        fn valid(tag: &str) -> bool {
            tag == "-"
                || (tag.len() == 64
                    && tag
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
        }
        (valid(poster) && valid(motion)).then_some(Self { poster, motion })
    }

    pub(super) fn respond(
        self,
        out: &mut impl Write,
        paired: bool,
        load: impl FnOnce() -> CoverState,
    ) -> io::Result<()> {
        if !paired {
            return out.write_all(b"COVER/1 DENIED\n");
        }
        let cover = match load() {
            CoverState::Pending => return out.write_all(b"COVER/1 PENDING\n"),
            CoverState::Empty => return out.write_all(b"COVER/1 EMPTY\n"),
            CoverState::Ready(cover) => cover,
        };
        fn changed<'b>(asset: &'b Asset, known: &str) -> &'b [u8] {
            if asset.digest == known {
                &[]
            } else {
                &asset.bytes
            }
        }
        let poster = changed(&cover.poster, self.poster);
        let (motion_tag, motion) = cover.motion.as_ref().map_or(("-", &[][..]), |asset| {
            (asset.digest.as_str(), changed(asset, self.motion))
        });
        writeln!(
            out,
            "COVER/1 OK {} {} {} {}",
            cover.poster.digest,
            poster.len(),
            motion_tag,
            motion.len()
        )?;
        out.write_all(poster)?;
        out.write_all(motion)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wallpaper::Cover;
    use sha2::{Digest, Sha256};
    use std::sync::Arc;

    fn asset(bytes: &[u8]) -> Asset {
        Asset {
            digest: format!("{:x}", Sha256::digest(bytes)),
            bytes: bytes.to_vec(),
        }
    }

    #[test]
    fn only_complete_conditional_requests_are_accepted() {
        let digest = "a".repeat(64);
        for bad in [
            "",
            "-",
            "- - extra",
            "AB -",
            "- -\r",
            &format!("{}0 -", digest),
        ] {
            assert!(Request::parse(format!("FLASHLINK_COVER/1 {bad}\n").as_bytes()).is_none());
        }
        assert!(Request::parse(b"FLASHLINK_COVER/1 - -").is_none());
        assert!(Request::parse(format!("FLASHLINK_COVER/1 - {digest}\n").as_bytes()).is_some());
    }

    #[test]
    fn discovery_alone_cannot_trigger_wallpaper_acquisition() {
        let request = Request::parse(b"FLASHLINK_COVER/1 - -\n").unwrap();
        let mut out = Vec::new();
        request
            .respond(&mut out, false, || panic!("unpaired peer read wallpaper"))
            .unwrap();
        assert_eq!(out, b"COVER/1 DENIED\n");
    }

    #[test]
    fn distinguish_a_pending_refresh_from_a_removed_cover() {
        for (state, expected) in [
            (CoverState::Pending, "PENDING"),
            (CoverState::Empty, "EMPTY"),
        ] {
            let mut out = Vec::new();
            Request {
                poster: "-",
                motion: "-",
            }
            .respond(&mut out, true, || state)
            .unwrap();
            assert_eq!(out, format!("COVER/1 {expected}\n").as_bytes());
        }
    }

    #[test]
    fn send_only_changed_bytes_and_explicitly_remove_an_old_animation() {
        let poster = asset(b"abc");
        let motion = asset(b"1234");
        let p = poster.digest.clone();
        let m = motion.digest.clone();
        let cover = Arc::new(Cover {
            poster,
            motion: Some(motion),
        });
        for (known_p, known_m, lengths, payload) in [
            ("-", "-", (3, 4), "abc1234"),
            (p.as_str(), "-", (0, 4), "1234"),
            ("-", m.as_str(), (3, 0), "abc"),
            (p.as_str(), m.as_str(), (0, 0), ""),
        ] {
            let mut out = Vec::new();
            let request = Request {
                poster: known_p,
                motion: known_m,
            };
            request
                .respond(&mut out, true, || CoverState::Ready(cover.clone()))
                .unwrap();
            assert_eq!(
                out,
                format!("COVER/1 OK {p} {} {m} {}\n{payload}", lengths.0, lengths.1).as_bytes()
            );
        }
        let mut out = Vec::new();
        Request {
            poster: &p,
            motion: &m,
        }
        .respond(&mut out, true, || {
            CoverState::Ready(Arc::new(Cover {
                poster: asset(b"abc"),
                motion: None,
            }))
        })
        .unwrap();
        assert_eq!(out, format!("COVER/1 OK {p} 0 - 0\n").as_bytes());
    }
}
