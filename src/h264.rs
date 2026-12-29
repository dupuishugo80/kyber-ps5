/// Reads how hard each picture was compressed: 0 is lossless-like, 51 the worst.
/// Only knows what the console's encoder produces (Main profile, whole frames).
#[derive(Default)]
pub struct QpReader {
    sps: Option<Sps>,
    pps: Option<Pps>,
}

struct Sps {
    frame_num_bits: u32,
    poc_bits: Option<u32>,
}

struct Pps {
    cabac: bool,
    bottom_poc: bool,
    weighted: bool,
    qp: i32,
}

struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    fn u(&mut self, n: u32) -> Option<u32> {
        (0..n).try_fold(0, |v, _| {
            let bit = self.data.get(self.at / 8)? >> (7 - self.at % 8) & 1;
            self.at += 1;
            Some(v << 1 | bit as u32)
        })
    }

    fn flag(&mut self) -> Option<bool> {
        Some(self.u(1)? == 1)
    }

    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while !self.flag()? {
            zeros += 1;
            if zeros > 24 {
                return None;
            }
        }
        Some((1 << zeros) - 1 + self.u(zeros)?)
    }

    fn se(&mut self) -> Option<i32> {
        let v = self.ue()? as i32;
        Some(if v % 2 == 1 { v / 2 + 1 } else { -(v / 2) })
    }
}

fn sps(b: &mut Bits) -> Option<Sps> {
    // Higher profiles have more fields here.
    if b.u(8)? > 88 {
        return None;
    }
    b.u(16)?;
    b.ue()?;
    let frame_num_bits = b.ue()? + 4;
    let poc_bits = match b.ue()? {
        0 => Some(b.ue()? + 4),
        2 => None,
        _ => return None,
    };
    b.ue()?;
    b.u(1)?;
    b.ue()?;
    b.ue()?;
    b.flag()?.then_some(Sps { frame_num_bits, poc_bits })
}

fn pps(b: &mut Bits) -> Option<Pps> {
    b.ue()?;
    b.ue()?;
    let (cabac, bottom_poc) = (b.flag()?, b.flag()?);
    if b.ue()? != 0 {
        return None;
    }
    b.ue()?;
    b.ue()?;
    let weighted = b.flag()?;
    b.u(2)?;
    let qp = 26 + b.se()?;
    b.se()?;
    b.se()?;
    b.u(2)?;
    (!b.flag()?).then_some(Pps { cabac, bottom_poc, weighted, qp })
}

fn slice(b: &mut Bits, header: u8, sps: &Sps, pps: &Pps) -> Option<i32> {
    let (idr, reference) = (header & 31 == 5, header & 0x60 != 0);
    b.ue()?;
    let intra = match b.ue()? % 5 {
        2 => true,
        0 if !pps.weighted => false,
        _ => return None,
    };
    b.ue()?;
    b.u(sps.frame_num_bits)?;
    if idr {
        b.ue()?;
    }
    if let Some(bits) = sps.poc_bits {
        b.u(bits)?;
        if pps.bottom_poc {
            b.se()?;
        }
    }
    if !intra {
        if b.flag()? {
            b.ue()?;
        }
        if b.flag()? {
            while b.ue()? != 3 {
                b.ue()?;
            }
        }
    }
    if reference && idr {
        b.u(2)?;
    } else if reference && b.flag()? {
        loop {
            match b.ue()? {
                0 => break,
                3 => {
                    b.ue()?;
                    b.ue()?;
                }
                5 => {}
                _ => {
                    b.ue()?;
                }
            }
        }
    }
    if pps.cabac && !intra {
        b.ue()?;
    }
    Some(pps.qp + b.se()?)
}

/// The stream headers carried by a key picture, without which a file cannot be read.
pub fn headers(picture: &[u8]) -> Vec<u8> {
    let starts: Vec<usize> = picture.windows(3).enumerate().filter(|(_, w)| w == &[0, 0, 1]).map(|(i, _)| i).take(8).collect();
    let mut out = vec![];
    for (n, &start) in starts.iter().enumerate() {
        let end = starts.get(n + 1).copied().unwrap_or(picture.len());
        if picture.get(start + 3).is_some_and(|h| matches!(h & 31, 7 | 8)) {
            let nal = &picture[start..end];
            // The zero before the next start code belongs to that code.
            let nal = nal.strip_suffix(&[0]).unwrap_or(nal);
            out.push(0);
            out.extend(nal);
        }
    }
    out
}

impl QpReader {
    /// `picture` is in Annex B format. Looks at its first slice only.
    pub fn read(&mut self, picture: &[u8]) -> Option<i32> {
        let mut at = 0;
        loop {
            at += picture.get(at..)?.windows(3).position(|w| w == [0, 0, 1])? + 3;
            let &header = picture.get(at)?;
            // The headers are short: no need to unescape the whole picture.
            let mut data = vec![];
            for &byte in &picture[at + 1..picture.len().min(at + 65)] {
                if byte != 3 || !data.ends_with(&[0, 0]) {
                    data.push(byte);
                }
            }
            let mut bits = Bits { data: &data, at: 0 };
            match header & 31 {
                7 => self.sps = sps(&mut bits),
                8 => self.pps = pps(&mut bits),
                1 | 5 => return slice(&mut bits, header, self.sps.as_ref()?, self.pps.as_ref()?),
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Start of the first pictures of a console capture. FFmpeg reads 29, 18 and 17.
    const PICTURES: [&[u8]; 3] = [
        &[
            0, 0, 0, 1, 9, 16, 0, 0, 0, 1, 103, 77, 64, 50, 145, 138, 1, 224, 8, 159, 151, 1, 106, 2,
            2, 2, 128, 0, 3, 233, 0, 1, 212, 192, 68, 208, 241, 241, 80, 0, 0, 0, 1, 104, 238, 60, 128, 0,
            0, 1, 101, 136, 128, 134, 127, 0, 47, 185, 8, 29, 175, 255, 9, 45, 153, 213, 249, 192, 184, 74, 207, 57,
            216, 124,
        ],
        &[
            0, 0, 0, 1, 9, 48, 0, 0, 1, 65, 154, 4, 66, 47, 120, 110, 171, 89, 155, 44, 79, 166, 89, 125,
            250, 10, 247, 149, 156, 52, 7, 189, 246,
        ],
        &[
            0, 0, 0, 1, 9, 48, 0, 0, 1, 65, 154, 8, 66, 111, 203, 4, 50, 84, 7, 121, 181, 95, 194, 21,
            226, 156, 171, 20, 98, 103, 214, 189, 37,
        ],
    ];

    #[test]
    fn reads_the_console_stream() {
        let mut reader = QpReader::default();
        assert_eq!(PICTURES.map(|p| reader.read(p)), [Some(29), Some(18), Some(17)]);
    }

    #[test]
    fn finds_the_headers_of_key_pictures_only() {
        let h = headers(PICTURES[0]);
        assert_eq!((&h[..4], h[4] & 31), (&[0, 0, 0, 1][..], 7));
        assert_eq!(h.windows(4).filter(|w| w == &[0, 0, 0, 1]).count(), 2);
        assert!(PICTURES[0].windows(h.len()).any(|w| w == h), "copied as they are");
        assert!(headers(PICTURES[1]).is_empty());
    }

    #[test]
    fn damaged_pictures_are_harmless() {
        let mut reader = QpReader::default();
        assert_eq!(reader.read(PICTURES[1]), None, "no header seen yet");
        for n in 0..PICTURES[0].len() {
            reader.read(&PICTURES[0][..n]);
        }
        assert_eq!(reader.read(&[0, 0, 1]), None);
        reader.read(PICTURES[0]);
        assert_eq!(reader.read(&[0, 0, 1, 0x41, 0, 0, 0, 0, 0, 0, 0, 0]), None);
    }
}
