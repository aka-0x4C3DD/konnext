//! Compact VT100/xterm escape parser and scrollback grid for the terminal viewer.
//!
//! Supported: printable UTF-8, C0 controls, cursor movement, erase/insert/delete,
//! scroll regions, SGR (16/256/true colour, bold, underline, reverse), save/restore cursor,
//! alternate screen (`?1047/?1049`) and cursor visibility. OSC strings and unknown sequences
//! are consumed without effect. East-Asian wide glyphs occupy a single cell.

use std::collections::VecDeque;

/// Scrollback lines kept above the visible screen.
pub const SCROLLBACK_LINES: usize = 2_000;
const MAX_CSI_PARAMS: usize = 16;

pub const ATTR_BOLD: u8 = 1;
pub const ATTR_UNDERLINE: u8 = 2;
pub const ATTR_REVERSE: u8 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TermColor {
    #[default]
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub fg: TermColor,
    pub bg: TermColor,
    pub attrs: u8,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            ch: ' ',
            fg: TermColor::Default,
            bg: TermColor::Default,
            attrs: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Ground,
    Escape,
    Csi,
    Osc,
    OscEscape,
    Charset,
}

#[derive(Debug, Clone, Copy, Default)]
struct Saved {
    x: usize,
    y: usize,
    pen: Cell,
}

#[derive(Debug, Clone)]
pub struct TermGrid {
    cols: usize,
    rows: usize,
    screen: Vec<Vec<Cell>>,
    scrollback: VecDeque<Vec<Cell>>,
    x: usize,
    y: usize,
    pen: Cell,
    saved: Saved,
    top: usize,
    bottom: usize,
    wrap_pending: bool,
    cursor_visible: bool,
    main_screen: Option<Vec<Vec<Cell>>>,
    mode: Mode,
    params: Vec<u16>,
    param_cur: Option<u16>,
    private: bool,
    utf8: Vec<u8>,
}

impl TermGrid {
    #[must_use]
    pub fn new(cols: u16, rows: u16) -> Self {
        let (cols, rows) = (usize::from(cols.max(1)), usize::from(rows.max(1)));
        Self {
            cols,
            rows,
            screen: vec![vec![Cell::default(); cols]; rows],
            scrollback: VecDeque::new(),
            x: 0,
            y: 0,
            pen: Cell::default(),
            saved: Saved::default(),
            top: 0,
            bottom: rows - 1,
            wrap_pending: false,
            cursor_visible: true,
            main_screen: None,
            mode: Mode::Ground,
            params: Vec::new(),
            param_cur: None,
            private: false,
            utf8: Vec::new(),
        }
    }

    #[must_use]
    pub const fn cols(&self) -> usize {
        self.cols
    }

    #[must_use]
    pub const fn rows(&self) -> usize {
        self.rows
    }

    /// Cursor position as `(column, row)` on the visible screen.
    #[must_use]
    pub const fn cursor(&self) -> (usize, usize) {
        (self.x, self.y)
    }

    #[must_use]
    pub const fn cursor_visible(&self) -> bool {
        self.cursor_visible
    }

    #[must_use]
    pub fn screen(&self) -> &[Vec<Cell>] {
        &self.screen
    }

    #[must_use]
    pub const fn scrollback(&self) -> &VecDeque<Vec<Cell>> {
        &self.scrollback
    }

    /// Scrollback followed by the visible screen, one trimmed string per line.
    #[must_use]
    pub fn text_lines(&self) -> Vec<String> {
        self.scrollback
            .iter()
            .chain(self.screen.iter())
            .map(|row| {
                row.iter()
                    .map(|c| c.ch)
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect()
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.byte(b);
        }
    }

    /// Resize the visible screen; rows pushed off the top join the scrollback.
    pub fn resize(&mut self, cols: u16, rows: u16) {
        let (cols, rows) = (usize::from(cols.max(1)), usize::from(rows.max(1)));
        while self.screen.len() > rows {
            let line = self.screen.remove(0);
            self.push_scrollback(line);
            self.y = self.y.saturating_sub(1);
        }
        let blank = self.blank();
        self.screen.resize_with(rows, || vec![blank; cols]);
        for row in &mut self.screen {
            row.resize(cols, blank);
        }
        self.cols = cols;
        self.rows = rows;
        self.top = 0;
        self.bottom = rows - 1;
        self.x = self.x.min(cols - 1);
        self.y = self.y.min(rows - 1);
        self.wrap_pending = false;
        self.main_screen = None;
    }

    fn blank(&self) -> Cell {
        Cell {
            bg: self.pen.bg,
            ..Cell::default()
        }
    }

    fn push_scrollback(&mut self, line: Vec<Cell>) {
        if self.main_screen.is_some() {
            return;
        }
        if self.scrollback.len() == SCROLLBACK_LINES {
            self.scrollback.pop_front();
        }
        self.scrollback.push_back(line);
    }

    fn byte(&mut self, b: u8) {
        match self.mode {
            Mode::Ground => self.ground(b),
            Mode::Escape => self.escape(b),
            Mode::Csi => self.csi_byte(b),
            Mode::Osc => match b {
                0x07 => self.mode = Mode::Ground,
                0x1b => self.mode = Mode::OscEscape,
                _ => {}
            },
            Mode::OscEscape | Mode::Charset => self.mode = Mode::Ground,
        }
    }

    fn ground(&mut self, b: u8) {
        if !self.utf8.is_empty() || b >= 0x80 {
            self.utf8_byte(b);
            return;
        }
        match b {
            0x1b => self.mode = Mode::Escape,
            0x08 => {
                self.x = self.x.saturating_sub(1);
                self.wrap_pending = false;
            }
            0x09 => {
                self.x = ((self.x / 8 + 1) * 8).min(self.cols - 1);
                self.wrap_pending = false;
            }
            0x0a..=0x0c => self.linefeed(),
            0x0d => {
                self.x = 0;
                self.wrap_pending = false;
            }
            0x20..=0x7e => self.put(char::from(b)),
            _ => {}
        }
    }

    fn utf8_byte(&mut self, b: u8) {
        self.utf8.push(b);
        let need = match self.utf8[0] {
            0xc2..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf4 => 4,
            _ => 0,
        };
        if need == 0 {
            self.utf8.clear();
            self.put('\u{fffd}');
        } else if self.utf8.len() >= need || (self.utf8.len() > 1 && b & 0xc0 != 0x80) {
            let ch = std::str::from_utf8(&self.utf8)
                .ok()
                .and_then(|s| s.chars().next())
                .unwrap_or('\u{fffd}');
            self.utf8.clear();
            self.put(ch);
        }
    }

    fn escape(&mut self, b: u8) {
        self.mode = Mode::Ground;
        match b {
            b'[' => {
                self.mode = Mode::Csi;
                self.params.clear();
                self.param_cur = None;
                self.private = false;
            }
            b']' => self.mode = Mode::Osc,
            b'(' | b')' | b'*' | b'+' | b'#' => self.mode = Mode::Charset,
            b'7' => self.save_cursor(),
            b'8' => self.restore_cursor(),
            b'D' => self.linefeed(),
            b'E' => {
                self.x = 0;
                self.linefeed();
            }
            b'M' => self.reverse_index(),
            b'c' => *self = Self::new(self.cols_u16(), self.rows_u16()).keep_scrollback(self),
            _ => {}
        }
    }

    fn cols_u16(&self) -> u16 {
        u16::try_from(self.cols).unwrap_or(u16::MAX)
    }

    fn rows_u16(&self) -> u16 {
        u16::try_from(self.rows).unwrap_or(u16::MAX)
    }

    fn keep_scrollback(mut self, old: &Self) -> Self {
        self.scrollback.clone_from(&old.scrollback);
        self
    }

    fn csi_byte(&mut self, b: u8) {
        match b {
            b'0'..=b'9' => {
                let d = u16::from(b - b'0');
                self.param_cur = Some(
                    self.param_cur
                        .unwrap_or(0)
                        .saturating_mul(10)
                        .saturating_add(d),
                );
            }
            b';' | b':' => self.push_param(),
            b'?' | b'>' | b'<' | b'=' => self.private = true,
            0x40..=0x7e => {
                self.push_param();
                self.mode = Mode::Ground;
                self.csi_dispatch(b);
            }
            0x1b => self.mode = Mode::Escape,
            _ => {}
        }
    }

    fn push_param(&mut self) {
        if self.params.len() < MAX_CSI_PARAMS {
            self.params.push(self.param_cur.take().unwrap_or(0));
        }
        self.param_cur = None;
    }

    /// Parameter `i`, with 0/missing replaced by `default`.
    fn arg(&self, i: usize, default: usize) -> usize {
        match self.params.get(i) {
            Some(&v) if v > 0 => usize::from(v),
            _ => default,
        }
    }

    fn csi_dispatch(&mut self, fin: u8) {
        if self.private {
            if matches!(fin, b'h' | b'l') {
                self.private_mode(fin == b'h');
            }
            return;
        }
        self.wrap_pending = false;
        match fin {
            b'A' => {
                let floor = if self.y >= self.top { self.top } else { 0 };
                self.y = self.y.saturating_sub(self.arg(0, 1)).max(floor);
            }
            b'B' => self.y = (self.y + self.arg(0, 1)).min(self.rows - 1),
            b'C' => self.x = (self.x + self.arg(0, 1)).min(self.cols - 1),
            b'D' => self.x = self.x.saturating_sub(self.arg(0, 1)),
            b'E' => {
                self.x = 0;
                self.y = (self.y + self.arg(0, 1)).min(self.rows - 1);
            }
            b'F' => {
                self.x = 0;
                self.y = self.y.saturating_sub(self.arg(0, 1));
            }
            b'G' => self.x = (self.arg(0, 1) - 1).min(self.cols - 1),
            b'd' => self.y = (self.arg(0, 1) - 1).min(self.rows - 1),
            b'H' | b'f' => {
                self.y = (self.arg(0, 1) - 1).min(self.rows - 1);
                self.x = (self.arg(1, 1) - 1).min(self.cols - 1);
            }
            b'J' => self.erase_display(self.params.first().copied().unwrap_or(0)),
            b'K' => self.erase_line(self.params.first().copied().unwrap_or(0)),
            b'L' => self.insert_lines(self.arg(0, 1)),
            b'M' => self.delete_lines(self.arg(0, 1)),
            b'@' => self.insert_chars(self.arg(0, 1)),
            b'P' => self.delete_chars(self.arg(0, 1)),
            b'X' => self.erase_chars(self.arg(0, 1)),
            b'S' => self.scroll_up(self.arg(0, 1)),
            b'T' => self.scroll_down(self.arg(0, 1)),
            b'm' => self.sgr(),
            b'r' => self.set_region(),
            b's' => self.save_cursor(),
            b'u' => self.restore_cursor(),
            _ => {}
        }
    }

    fn private_mode(&mut self, set: bool) {
        for &p in &self.params.clone() {
            match p {
                25 => self.cursor_visible = set,
                47 | 1047 | 1049 => self.alt_screen(set),
                _ => {}
            }
        }
    }

    fn alt_screen(&mut self, enter: bool) {
        if enter && self.main_screen.is_none() {
            let blank = vec![vec![Cell::default(); self.cols]; self.rows];
            self.main_screen = Some(std::mem::replace(&mut self.screen, blank));
            self.x = 0;
            self.y = 0;
        } else if !enter && let Some(main) = self.main_screen.take() {
            self.screen = main;
        }
    }

    fn save_cursor(&mut self) {
        self.saved = Saved {
            x: self.x,
            y: self.y,
            pen: self.pen,
        };
    }

    fn restore_cursor(&mut self) {
        self.x = self.saved.x.min(self.cols - 1);
        self.y = self.saved.y.min(self.rows - 1);
        self.pen = self.saved.pen;
        self.wrap_pending = false;
    }

    fn set_region(&mut self) {
        let top = self.arg(0, 1) - 1;
        let bottom = self.arg(1, self.rows) - 1;
        if top < bottom && bottom < self.rows {
            self.top = top;
            self.bottom = bottom;
            self.x = 0;
            self.y = 0;
        }
    }

    fn put(&mut self, ch: char) {
        if self.wrap_pending {
            self.x = 0;
            self.linefeed();
            self.wrap_pending = false;
        }
        self.screen[self.y][self.x] = Cell { ch, ..self.pen };
        if self.x + 1 == self.cols {
            self.wrap_pending = true;
        } else {
            self.x += 1;
        }
    }

    fn linefeed(&mut self) {
        if self.y == self.bottom {
            self.scroll_up(1);
        } else if self.y + 1 < self.rows {
            self.y += 1;
        }
    }

    fn reverse_index(&mut self) {
        if self.y == self.top {
            self.scroll_down(1);
        } else {
            self.y = self.y.saturating_sub(1);
        }
    }

    fn scroll_up(&mut self, n: usize) {
        for _ in 0..n.min(self.rows) {
            let line = self.screen.remove(self.top);
            if self.top == 0 {
                self.push_scrollback(line);
            }
            let blank = vec![self.blank(); self.cols];
            self.screen.insert(self.bottom, blank);
        }
    }

    fn scroll_down(&mut self, n: usize) {
        for _ in 0..n.min(self.rows) {
            self.screen.remove(self.bottom);
            let blank = vec![self.blank(); self.cols];
            self.screen.insert(self.top, blank);
        }
    }

    fn in_region(&self) -> bool {
        (self.top..=self.bottom).contains(&self.y)
    }

    fn insert_lines(&mut self, n: usize) {
        if !self.in_region() {
            return;
        }
        for _ in 0..n.min(self.bottom - self.y + 1) {
            self.screen.remove(self.bottom);
            let blank = vec![self.blank(); self.cols];
            self.screen.insert(self.y, blank);
        }
    }

    fn delete_lines(&mut self, n: usize) {
        if !self.in_region() {
            return;
        }
        for _ in 0..n.min(self.bottom - self.y + 1) {
            self.screen.remove(self.y);
            let blank = vec![self.blank(); self.cols];
            self.screen.insert(self.bottom, blank);
        }
    }

    fn insert_chars(&mut self, n: usize) {
        let blank = self.blank();
        let row = &mut self.screen[self.y];
        for _ in 0..n.min(self.cols - self.x) {
            row.pop();
            row.insert(self.x, blank);
        }
    }

    fn delete_chars(&mut self, n: usize) {
        let blank = self.blank();
        let row = &mut self.screen[self.y];
        for _ in 0..n.min(self.cols - self.x) {
            row.remove(self.x);
            row.push(blank);
        }
    }

    fn erase_chars(&mut self, n: usize) {
        let blank = self.blank();
        let end = (self.x + n).min(self.cols);
        self.screen[self.y][self.x..end].fill(blank);
    }

    fn erase_line(&mut self, mode: u16) {
        let blank = self.blank();
        let row = &mut self.screen[self.y];
        match mode {
            0 => row[self.x..].fill(blank),
            1 => row[..=self.x].fill(blank),
            _ => row.fill(blank),
        }
    }

    fn erase_display(&mut self, mode: u16) {
        let blank = self.blank();
        match mode {
            0 => {
                self.erase_line(0);
                self.screen[self.y + 1..]
                    .iter_mut()
                    .for_each(|r| r.fill(blank));
            }
            1 => {
                self.erase_line(1);
                self.screen[..self.y].iter_mut().for_each(|r| r.fill(blank));
            }
            2 => self.screen.iter_mut().for_each(|r| r.fill(blank)),
            _ => self.scrollback.clear(),
        }
    }

    fn sgr(&mut self) {
        let params = if self.params.is_empty() {
            vec![0]
        } else {
            self.params.clone()
        };
        let mut i = 0;
        while i < params.len() {
            i += self.sgr_one(&params[i..]);
        }
    }

    /// Apply the SGR code at the head of `p`; returns how many params were consumed.
    fn sgr_one(&mut self, p: &[u16]) -> usize {
        match p[0] {
            0 => self.pen = Cell::default(),
            1 => self.pen.attrs |= ATTR_BOLD,
            4 => self.pen.attrs |= ATTR_UNDERLINE,
            7 => self.pen.attrs |= ATTR_REVERSE,
            22 => self.pen.attrs &= !ATTR_BOLD,
            24 => self.pen.attrs &= !ATTR_UNDERLINE,
            27 => self.pen.attrs &= !ATTR_REVERSE,
            n @ 30..=37 => self.pen.fg = TermColor::Indexed(u8::try_from(n - 30).unwrap_or(0)),
            n @ 90..=97 => self.pen.fg = TermColor::Indexed(u8::try_from(n - 82).unwrap_or(0)),
            n @ 40..=47 => self.pen.bg = TermColor::Indexed(u8::try_from(n - 40).unwrap_or(0)),
            n @ 100..=107 => self.pen.bg = TermColor::Indexed(u8::try_from(n - 92).unwrap_or(0)),
            39 => self.pen.fg = TermColor::Default,
            49 => self.pen.bg = TermColor::Default,
            38 | 48 => return self.sgr_extended(p),
            _ => {}
        }
        1
    }

    fn sgr_extended(&mut self, p: &[u16]) -> usize {
        let byte = |v: u16| u8::try_from(v.min(255)).unwrap_or(255);
        let (color, used) = match p.get(1) {
            Some(5) if p.len() >= 3 => (TermColor::Indexed(byte(p[2])), 3),
            Some(2) if p.len() >= 5 => (TermColor::Rgb(byte(p[2]), byte(p[3]), byte(p[4])), 5),
            _ => return p.len(),
        };
        if p[0] == 38 {
            self.pen.fg = color;
        } else {
            self.pen.bg = color;
        }
        used
    }
}
