/*
Read N lines from log-file
*/
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::io::{Read, Result, Seek, SeekFrom};
use std::path::Path;

const CHUNK_SIZE: u64 = 4 * 1024;

pub fn read<P: AsRef<Path>>(path: P, page: isize, page_size: usize) -> Result<String> {
    if page < 0 {
        read_backward(path, -page as usize, page_size)
    } else {
        read_forward(path, page as usize, page_size)
    }
}

pub fn read_backward<P: AsRef<Path>>(path: P, page: usize, page_size: usize) -> Result<String> {
    let f = File::open(path)?;
    if page == 0 || page_size == 0 {
        return Ok(String::new());
    }
    let mut f = BufReader::new(f);
    f.seek(SeekFrom::End(0))?;
    let mut pos = f.stream_position()?;
    let mut line_total = page_size * page;
    if pos > 0 {
        f.seek(SeekFrom::End(-1))?;
        let mut last_byte = [0];
        f.read_exact(&mut last_byte)?;
        if last_byte[0] == b'\n' {
            line_total += 1;
        }
    }
    let mut buf = [0; CHUNK_SIZE as usize];
    'OUTER: while pos > 0 {
        let end = pos;
        pos = pos.saturating_sub(CHUNK_SIZE);
        f.seek(SeekFrom::Start(pos))?;
        let bytes = f.read(&mut buf[..(end - pos) as usize])?;
        for i in (0..bytes).rev().filter(|i| buf[*i] == 0x0A) {
            line_total -= 1;
            if line_total == 0 {
                pos += i as u64 + 1; //offset of first line
                break 'OUTER;
            }
        }
    }
    f.seek(SeekFrom::Start(pos))?;
    let mut res = String::with_capacity(CHUNK_SIZE as usize);
    for _line in 0..page_size {
        let readed = f.read_line(&mut res)?;
        if readed == 0 {
            break;
        }
    }
    Ok(res)
}

pub fn read_forward<P: AsRef<Path>>(path: P, page: usize, page_size: usize) -> Result<String> {
    let f = File::open(path)?;
    let mut f = BufReader::new(f);
    let line_start = page_size * page;
    let line_end = page_size * (page + 1);
    let mut buf = String::with_capacity(CHUNK_SIZE as usize);
    for line in 0..line_end {
        let readed = f.read_line(&mut buf)?;
        if readed == 0 {
            break;
        }
        if line < line_start {
            buf.clear();
        }
    }
    Ok(buf)
}

#[rustfmt::skip]
#[test]
fn test_read() {
    let lines = read(file!(), -1, 3).unwrap();
    assert_eq!(lines, "-3\n*/\n}\n", "lines -3..-1");
    let lines = read(file!(), -2, 3).unwrap();
    assert_eq!(lines, "-6\n-5\n-4\n", "lines -6..-4");
    let lines = read(file!(), -999, 3).unwrap();
    assert_eq!(lines, "/*\nRead N lines from log-file\n*/\n", "lines -999");
    let lines = read(file!(), 0, 3).unwrap();
    assert_eq!(lines, "/*\nRead N lines from log-file\n*/\n", "lines 0..2");
    let lines = read(file!(), 999, 3).unwrap();
    assert_eq!(lines, "", "lines +999");
/*
-6
-5
-4
-3
*/
}
