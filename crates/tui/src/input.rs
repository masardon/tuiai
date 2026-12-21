pub struct Input {
    pub text: String,
    pub cursor: usize,
}

impl Default for Input {
    fn default() -> Input {
        Input::new()
    }
}

impl Input {
    pub fn new() -> Input {
        Input {
            text: String::new(),
            cursor: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.text.chars().count()
    }

    pub fn set_text(&mut self, s: impl Into<String>) {
        self.text = s.into();
        self.cursor = self.text.chars().count();
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
    }

    fn byte_of(&self, char_idx: usize) -> usize {
        self.text
            .char_indices()
            .nth(char_idx)
            .map(|(b, _)| b)
            .unwrap_or(self.text.len())
    }

    pub fn insert_char(&mut self, c: char) {
        let b = self.byte_of(self.cursor);
        self.text.insert(b, c);
        self.cursor += 1;
    }

    pub fn insert_str(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        let b = self.byte_of(self.cursor);
        self.text.insert_str(b, s);
        self.cursor += s.chars().count();
    }

    pub fn backspace(&mut self) {
        if self.cursor > 0 {
            let start = self.byte_of(self.cursor - 1);
            let end = self.byte_of(self.cursor);
            self.text.replace_range(start..end, "");
            self.cursor -= 1;
        }
    }

    pub fn delete(&mut self) {
        if self.cursor < self.len() {
            let start = self.byte_of(self.cursor);
            let end = self.byte_of(self.cursor + 1);
            self.text.replace_range(start..end, "");
        }
    }

    fn word_left_index(&self) -> usize {
        let chars: Vec<char> = self.text.chars().collect();
        let mut i = self.cursor.min(chars.len());
        while i > 0 && chars[i - 1].is_whitespace() {
            i -= 1;
        }
        while i > 0 && !chars[i - 1].is_whitespace() {
            i -= 1;
        }
        i
    }

    pub fn delete_word_back(&mut self) {
        let target = self.word_left_index();
        if target == self.cursor {
            return;
        }
        let start = self.byte_of(target);
        let end = self.byte_of(self.cursor);
        self.text.replace_range(start..end, "");
        self.cursor = target;
    }

    pub fn move_left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn move_right(&mut self) {
        if self.cursor < self.len() {
            self.cursor += 1;
        }
    }

    pub fn move_word_left(&mut self) {
        self.cursor = self.word_left_index();
    }

    pub fn move_word_right(&mut self) {
        let chars: Vec<char> = self.text.chars().collect();
        let n = chars.len();
        let mut i = self.cursor;
        while i < n && chars[i].is_whitespace() {
            i += 1;
        }
        while i < n && !chars[i].is_whitespace() {
            i += 1;
        }
        self.cursor = i;
    }

    fn line_bounds(&self, pos: usize) -> (usize, usize) {
        let chars: Vec<char> = self.text.chars().collect();
        let pos = pos.min(chars.len());
        let start = chars[..pos]
            .iter()
            .rposition(|&c| c == '\n')
            .map(|i| i + 1)
            .unwrap_or(0);
        let end = chars[pos..]
            .iter()
            .position(|&c| c == '\n')
            .map(|i| pos + i)
            .unwrap_or(chars.len());
        (start, end)
    }

    pub fn home(&mut self) {
        let pos = self.cursor.min(self.len());
        let (start, _) = self.line_bounds(pos);
        self.cursor = start;
    }

    pub fn end(&mut self) {
        let pos = self.cursor.min(self.len());
        let (_, end) = self.line_bounds(pos);
        self.cursor = end;
    }

    pub fn move_up(&mut self) -> bool {
        self.move_vertically(true)
    }

    pub fn move_down(&mut self) -> bool {
        self.move_vertically(false)
    }

    fn move_vertically(&mut self, up: bool) -> bool {
        let chars: Vec<char> = self.text.chars().collect();
        let pos = self.cursor.min(chars.len());
        let line_start = chars[..pos]
            .iter()
            .rposition(|&c| c == '\n')
            .map(|i| i + 1)
            .unwrap_or(0);
        let col = pos - line_start;
        if up {
            if line_start == 0 {
                return false;
            }
            let prev_end = line_start - 1;
            let prev_start = chars[..prev_end]
                .iter()
                .rposition(|&c| c == '\n')
                .map(|i| i + 1)
                .unwrap_or(0);
            let prev_len = prev_end - prev_start;
            self.cursor = prev_start + col.min(prev_len);
        } else {
            let line_end = chars[pos..]
                .iter()
                .position(|&c| c == '\n')
                .map(|i| pos + i)
                .unwrap_or(chars.len());
            if line_end == chars.len() {
                return false;
            }
            let next_start = line_end + 1;
            let next_end = chars[next_start..]
                .iter()
                .position(|&c| c == '\n')
                .map(|i| next_start + i)
                .unwrap_or(chars.len());
            let next_len = next_end - next_start;
            self.cursor = next_start + col.min(next_len);
        }
        true
    }

    pub fn is_single_line(&self) -> bool {
        !self.text.contains('\n')
    }

    pub fn cursor_pos(&self, inner_w: u16) -> (u16, u16) {
        let w = inner_w.max(1) as usize;
        let mut x = 0usize;
        let mut y = 0usize;
        for (i, c) in self.text.chars().enumerate() {
            if i >= self.cursor {
                break;
            }
            if c == '\n' {
                y += 1;
                x = 0;
            } else {
                if x == w {
                    y += 1;
                    x = 0;
                }
                x += 1;
            }
        }
        if x == w {
            x = 0;
            y += 1;
        }
        (x as u16, y as u16)
    }

    pub fn rows(&self, inner_w: u16) -> u16 {
        self.wrapped_lines(inner_w).len() as u16
    }

    /// Hard-wrap the text into visual rows using the same rules as
    /// `rows()`/`cursor_pos()`: one char per cell, break at `inner_w`,
    /// explicit '\n' always breaks. Rendering these lines without ratatui's
    /// `Wrap` (which word-wraps) keeps the drawn text and the cursor math
    /// in lock-step.
    pub fn wrapped_lines(&self, inner_w: u16) -> Vec<String> {
        let w = inner_w.max(1) as usize;
        let mut out: Vec<String> = Vec::new();
        let mut cur = String::new();
        let mut cur_len = 0usize;
        for c in self.text.chars() {
            if c == '\n' {
                out.push(std::mem::take(&mut cur));
                cur_len = 0;
            } else {
                if cur_len == w {
                    out.push(std::mem::take(&mut cur));
                    cur_len = 0;
                }
                cur.push(c);
                cur_len += 1;
            }
        }
        out.push(cur);
        out
    }

    pub fn scroll_to_cursor(&self, inner_w: u16, visible_h: u16) -> u16 {
        let (_, cy) = self.cursor_pos(inner_w);
        let vis = visible_h.max(1) as usize;
        (cy as usize).saturating_sub(vis - 1) as u16
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_at_cursor() {
        let mut inp = Input::new();
        inp.insert_str("hello world");
        assert_eq!(inp.cursor, 11);
        for _ in 0..6 {
            inp.move_left();
        }
        assert_eq!(inp.cursor, 5);
        inp.insert_str("XX ");
        assert_eq!(inp.text, "helloXX  world");
        inp.backspace();
        assert_eq!(inp.text, "helloXX world");
        assert_eq!(inp.cursor, 7);
        inp.delete();
        assert_eq!(inp.text, "helloXXworld");
        assert_eq!(inp.cursor, 7);
    }

    #[test]
    fn backspace_multibyte_safe() {
        let mut inp = Input::new();
        inp.insert_str("hél→o");
        assert_eq!(inp.len(), 5);
        inp.backspace();
        inp.backspace();
        assert_eq!(inp.text, "hél");
        assert_eq!(inp.cursor, 3);
    }

    #[test]
    fn word_operations() {
        let mut inp = Input::new();
        inp.insert_str("foo bar baz");
        inp.move_word_left();
        assert_eq!(inp.cursor, 8);
        inp.delete_word_back();
        assert_eq!(inp.text, "foo baz");
        assert_eq!(inp.cursor, 4);
        inp.delete_word_back();
        assert_eq!(inp.text, "baz");
        assert_eq!(inp.cursor, 0);
        inp.move_word_right();
        assert_eq!(inp.cursor, 3);
        inp.move_word_right();
        assert_eq!(inp.cursor, 3);
        inp.insert_str(" two");
        inp.move_word_left();
        assert_eq!(inp.cursor, 4);
        inp.delete_word_back();
        assert_eq!(inp.text, "two");
        assert_eq!(inp.cursor, 0);
    }

    #[test]
    fn home_end_line_wise() {
        let mut inp = Input::new();
        inp.insert_str("one\ntwo\nthree");
        inp.move_word_left();
        assert_eq!(inp.cursor, 8);
        inp.home();
        assert_eq!(inp.cursor, 8);
        inp.end();
        assert_eq!(inp.cursor, 13);
        inp.move_up();
        assert_eq!(inp.cursor, 7);
        inp.home();
        assert_eq!(inp.cursor, 4);
        inp.end();
        assert_eq!(inp.cursor, 7);
        inp.move_up();
        assert_eq!(inp.cursor, 3);
    }

    #[test]
    fn vertical_moves_preserve_column() {
        let mut inp = Input::new();
        inp.insert_str("abcdef\nxy\nlongline");
        assert_eq!(inp.cursor, 18);
        assert!(inp.move_up());
        assert_eq!(inp.cursor, 9);
        assert!(inp.move_up());
        assert_eq!(inp.cursor, 2);
        assert!(!inp.move_up());
        assert!(inp.move_down());
        assert_eq!(inp.cursor, 9);
        assert!(inp.move_down());
        assert_eq!(inp.cursor, 12);
        assert!(!inp.move_down());
        inp.set_text("ab\ncdefg");
        inp.move_left();
        inp.move_left();
        inp.move_left();
        assert_eq!(inp.cursor, 5);
        assert!(inp.move_up());
        assert_eq!(inp.cursor, 2);
        assert!(inp.move_down());
        assert_eq!(inp.cursor, 5);
    }

    #[test]
    fn set_text_and_clear() {
        let mut inp = Input::new();
        inp.set_text("abc");
        assert_eq!(inp.cursor, 3);
        inp.clear();
        assert_eq!(inp.cursor, 0);
        assert!(inp.text.is_empty());
        assert!(inp.is_single_line());
    }

    #[test]
    fn cursor_pos_with_wrap_and_newlines() {
        let mut inp = Input::new();
        inp.insert_str("hello\nwor");
        inp.move_left();
        let (x, y) = inp.cursor_pos(10);
        assert_eq!((x, y), (2, 1));
        let mut w = Input::new();
        w.insert_str("0123456789AB");
        let (x, y) = w.cursor_pos(10);
        assert_eq!((x, y), (2, 1));
        let (x, y) = w.cursor_pos(4);
        assert_eq!((x, y), (0, 3));
        let mut e = Input::new();
        e.insert_str("a\nb");
        e.end();
        let (x, y) = e.cursor_pos(10);
        assert_eq!((x, y), (1, 1));
    }

    #[test]
    fn rows_count_wrapping_and_newlines() {
        let mut inp = Input::new();
        assert_eq!(inp.rows(10), 1, "empty input is one row");
        inp.insert_str("0123456789AB");
        assert_eq!(inp.rows(10), 2, "12 chars on width 10 wrap to 2 rows");
        inp.set_text("hello\nwor");
        assert_eq!(inp.rows(10), 2);
        inp.set_text("a\nb\nc\nd\ne\nf\ng\nh\ni\nj");
        assert_eq!(inp.rows(80), 10);
        inp.set_text("");
        assert_eq!(inp.rows(10), 1);
    }

    #[test]
    fn wrapped_lines_match_rows_and_content() {
        let mut inp = Input::new();
        assert_eq!(inp.wrapped_lines(10), vec!["".to_string()]);
        inp.set_text("hello\nwor");
        assert_eq!(
            inp.wrapped_lines(10),
            vec!["hello".to_string(), "wor".to_string()]
        );
        inp.set_text("0123456789AB");
        assert_eq!(
            inp.wrapped_lines(10),
            vec!["0123456789".to_string(), "AB".to_string()]
        );
        inp.set_text("a\nb\nc");
        assert_eq!(
            inp.wrapped_lines(80),
            vec!["a".to_string(), "b".to_string(), "c".to_string()]
        );
        inp.set_text("hello\n");
        assert_eq!(
            inp.wrapped_lines(10),
            vec!["hello".to_string(), "".to_string()]
        );
    }

    #[test]
    fn wrapped_lines_rows_stay_consistent() {
        let cases = [
            "",
            "one two three four five six seven eight",
            "a\nbb\nccc\ndddd",
            "0123456789ABCDEF",
            "x y z \n\n tail",
        ];
        for text in cases {
            let mut inp = Input::new();
            inp.set_text(text);
            for w in [1u16, 3, 7, 40] {
                let lines = inp.wrapped_lines(w);
                assert_eq!(
                    lines.len() as u16,
                    inp.rows(w),
                    "rows vs lines for {text:?} w={w}"
                );
                for l in &lines {
                    assert!(l.chars().count() <= w as usize, "line too long: {l:?}");
                }
            }
        }
    }

    #[test]
    fn scroll_follows_cursor() {
        let mut inp = Input::new();
        inp.insert_str("l0\nl1\nl2\nl3\nl4\nl5\nl6\nl7\nl8\nl9");
        assert_eq!(
            inp.scroll_to_cursor(80, 6),
            4,
            "cursor on row 9, 6 visible -> skip 4"
        );
        assert_eq!(inp.scroll_to_cursor(80, 10), 0, "all rows visible");
        for _ in 0..3 {
            inp.move_up();
        }
        assert_eq!(inp.cursor_pos(80).1, 6);
        assert_eq!(
            inp.scroll_to_cursor(80, 6),
            1,
            "cursor row 6, 6 visible -> skip 1"
        );
        inp.cursor = 0;
        assert_eq!(inp.scroll_to_cursor(80, 6), 0, "cursor at top -> no scroll");
    }
}
