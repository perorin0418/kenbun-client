//! 途中まででも再生できる MP4（断片ごとに書く形式）の、書きかけの部分を取り除く。

use std::fs::OpenOptions;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

/// 最後まで書けている断片だけを残し、残した長さ（ミリ秒）を返す。
pub fn cut_unfinished_part(path: &Path) -> io::Result<i64> {
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    let size = file.metadata()?.len();
    let mut timescale = 0;
    let mut default_duration = 0;
    let mut duration = 0;
    let mut end = 0;
    let mut position = 0;
    let mut fragment = None;
    while let Some((kind, header, length)) = read_header(&mut file, position, size)? {
        match &kind {
            b"moov" => {
                let moov = read_body(&mut file, position + header, length - header)?;
                timescale = find_timescale(&moov);
                default_duration = find_default_duration(&moov);
            }
            b"moof" => {
                let moof = read_body(&mut file, position + header, length - header)?;
                fragment = Some(fragment_duration(&moof, default_duration));
            }
            b"mdat" => duration += fragment.take().unwrap_or(0),
            _ => {}
        }
        position += length;
        // moof だけで終わっている断片は、内容が無いので残さない
        if fragment.is_none() {
            end = position;
        }
    }
    if timescale == 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "再生に必要な情報がありません"));
    }
    file.set_len(end)?;
    file.sync_all()?;
    Ok((duration * 1_000 / timescale) as i64)
}

/// 箱の種類・見出しの長さ・全体の長さ。最後まで書けていなければ None
fn read_header(file: &mut (impl Read + Seek), at: u64, size: u64) -> io::Result<Option<([u8; 4], u64, u64)>> {
    if at + 8 > size {
        return Ok(None);
    }
    let head = read_body(file, at, 8)?;
    let mut length = u64::from(number(&head, 0));
    let mut header = 8;
    if length == 1 && at + 16 <= size {
        let long = read_body(file, at + 8, 8)?;
        length = u64::from(number(&long, 0)) << 32 | u64::from(number(&long, 4));
        header = 16;
    }
    let complete = length >= header && at.checked_add(length).is_some_and(|end| end <= size);
    Ok(complete.then_some(([head[4], head[5], head[6], head[7]], header, length)))
}

fn read_body(file: &mut (impl Read + Seek), at: u64, length: u64) -> io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(at))?;
    let mut body = Vec::new();
    file.take(length).read_to_end(&mut body)?;
    Ok(body)
}

fn number(bytes: &[u8], at: usize) -> u32 {
    bytes.get(at..at + 4).map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

/// 中の箱を順にたどる。
fn children(body: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    let mut rest = body;
    std::iter::from_fn(move || {
        let length = number(rest, 0) as usize;
        if length < 8 || length > rest.len() {
            return None;
        }
        let (this, next) = rest.split_at(length);
        rest = next;
        Some((&this[4..8], &this[8..]))
    })
}

fn child<'a>(body: &'a [u8], kind: &[u8]) -> Option<&'a [u8]> {
    children(body).find(|(k, _)| *k == kind).map(|(_, b)| b)
}

/// 1 秒を表す数（moov/trak/mdia/mdhd）。1 つのファイルには 1 つの内容だけが入っている
fn find_timescale(moov: &[u8]) -> u64 {
    let header = child(moov, b"trak").and_then(|b| child(b, b"mdia")).and_then(|b| child(b, b"mdhd"));
    header.map_or(0, |h| u64::from(number(h, if h.first() == Some(&1) { 20 } else { 12 })))
}

/// 断片に長さが書かれていないときの、画像か音 1 つの長さ（moov/mvex/trex）
fn find_default_duration(moov: &[u8]) -> u64 {
    let defaults = child(moov, b"mvex").and_then(|b| child(b, b"trex"));
    defaults.map_or(0, |b| u64::from(number(b, 12)))
}

/// 断片の長さ。画像か音ごとの長さ（trun）か、共通の長さ（tfhd か trex）の合計
fn fragment_duration(moof: &[u8], default: u64) -> u64 {
    let Some(track) = child(moof, b"traf") else { return 0 };
    let common = child(track, b"tfhd").and_then(common_duration).unwrap_or(default);
    children(track).filter(|(k, _)| *k == b"trun").map(|(_, run)| run_duration(run, common)).sum()
}

fn common_duration(tfhd: &[u8]) -> Option<u64> {
    let flags = number(tfhd, 0) & 0xff_ffff;
    if flags & 0x8 == 0 {
        return None;
    }
    let mut at = 8;
    at += if flags & 0x1 != 0 { 8 } else { 0 };
    at += if flags & 0x2 != 0 { 4 } else { 0 };
    Some(u64::from(number(tfhd, at)))
}

fn run_duration(trun: &[u8], common: u64) -> u64 {
    let flags = number(trun, 0) & 0xff_ffff;
    let count = number(trun, 4) as usize;
    if flags & 0x100 == 0 {
        return count as u64 * common;
    }
    let start = 8 + [0x1, 0x4].iter().filter(|f| flags & **f != 0).count() * 4;
    let each = [0x100, 0x200, 0x400, 0x800].iter().filter(|f| flags & **f != 0).count() * 4;
    let most = trun.len().saturating_sub(start) / each;
    (0..count.min(most)).map(|i| u64::from(number(trun, start + i * each))).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = (body.len() as u32 + 8).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(body);
        out
    }

    fn numbers(values: &[u32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_be_bytes()).collect()
    }

    fn head() -> Vec<u8> {
        let mdhd = make(b"mdhd", &numbers(&[0, 0, 0, 1_000, 0, 0]));
        let moov = make(b"moov", &make(b"trak", &make(b"mdia", &mdhd)));
        [make(b"ftyp", b"mp42"), moov].concat()
    }

    /// 1 秒の画像が `count` 枚の断片
    fn fragment(count: u32) -> Vec<u8> {
        let tfhd = make(b"tfhd", &numbers(&[0x8, 1, 1_000]));
        let trun = make(b"trun", &numbers(&[0, count]));
        let moof = make(b"moof", &make(b"traf", &[tfhd, trun].concat()));
        [moof, make(b"mdat", &[7; 50])].concat()
    }

    fn cut(content: &[u8]) -> (io::Result<i64>, u64) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.mp4");
        std::fs::write(&path, content).unwrap();
        (cut_unfinished_part(&path), std::fs::metadata(&path).unwrap().len())
    }

    #[test]
    fn keeps_complete_fragments_only() {
        let complete = [head(), fragment(10), fragment(5)].concat();
        let next = fragment(10);
        // どこで途切れても、書き終えた 15 秒分が残る
        for written in 0..next.len() {
            let (duration, size) = cut(&[complete.clone(), next[..written].to_vec()].concat());
            assert_eq!((duration.unwrap(), size), (15_000, complete.len() as u64), "{written}");
        }
        assert_eq!(cut(&[complete, next].concat()).0.unwrap(), 25_000);
    }

    #[test]
    fn durations_written_per_sample() {
        let trun = make(b"trun", &numbers(&[0x301, 2, 99, 1_000, 5, 500, 6]));
        let moof = make(b"moof", &make(b"traf", &[make(b"tfhd", &numbers(&[0, 1])), trun].concat()));
        assert_eq!(cut(&[head(), moof, make(b"mdat", b"x")].concat()).0.unwrap(), 1_500);
    }

    #[test]
    fn duration_written_only_in_the_header() {
        let mdhd = make(b"mdhd", &numbers(&[0, 0, 0, 1_000, 0, 0]));
        let trak = make(b"trak", &make(b"mdia", &mdhd));
        let mvex = make(b"mvex", &make(b"trex", &numbers(&[0, 1, 1, 1_000, 0, 0])));
        let moov = make(b"moov", &[trak, mvex].concat());
        let traf = [make(b"tfhd", &numbers(&[0, 1])), make(b"trun", &numbers(&[0, 5]))].concat();
        let moof = make(b"moof", &make(b"traf", &traf));
        assert_eq!(cut(&[moov, moof, make(b"mdat", b"x")].concat()).0.unwrap(), 5_000);
    }

    #[test]
    fn nothing_playable() {
        assert!(cut(b"").0.is_err());
        assert_eq!(cut(&head()).0.unwrap(), 0);
    }
}
