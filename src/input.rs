use zeroize::Zeroize;

pub enum Edit {
    Insert(String),
    Backspace,
    Delete,
    DeleteWord,
    DeleteToStart,
    Left,
    Right,
    WordLeft,
    WordRight,
    Home,
    End,
}

pub struct Input {
    text: String,
    cursor: usize,
}

impl Default for Input {
    fn default() -> Self {
        Self { text: String::with_capacity(4096), cursor: 0 }
    }
}

impl Input {
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    fn before(&self) -> usize {
        self.text[..self.cursor].char_indices().next_back().map_or(0, |(i, _)| i)
    }

    fn after(&self) -> usize {
        self.text[self.cursor..].chars().next().map_or(self.cursor, |c| self.cursor + c.len_utf8())
    }

    fn word_start(&self) -> usize {
        let word = self.text[..self.cursor].trim_end_matches(' ');
        word.rfind(' ').map_or(0, |i| i + 1)
    }

    fn word_end(&self) -> usize {
        let rest = &self.text[self.cursor..];
        let word = rest.trim_start_matches(' ');
        let skipped = self.cursor + rest.len() - word.len();
        word.find(' ').map_or(self.text.len(), |i| skipped + i)
    }

    fn delete_from(&mut self, start: usize) {
        self.text.replace_range(start..self.cursor, "");
        self.cursor = start;
    }

    pub fn apply(&mut self, edit: Edit) {
        match edit {
            Edit::Insert(mut new) => {
                self.text.insert_str(self.cursor, &new);
                self.cursor += new.len();
                new.zeroize();
            }
            Edit::Backspace => self.delete_from(self.before()),
            Edit::Delete => self.text.replace_range(self.cursor..self.after(), ""),
            Edit::DeleteWord => self.delete_from(self.word_start()),
            Edit::DeleteToStart => self.delete_from(0),
            Edit::Left => self.cursor = self.before(),
            Edit::Right => self.cursor = self.after(),
            Edit::WordLeft => self.cursor = self.word_start(),
            Edit::WordRight => self.cursor = self.word_end(),
            Edit::Home => self.cursor = 0,
            Edit::End => self.cursor = self.text.len(),
        }
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        self.text.zeroize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(text: &str, edits: Vec<Edit>) -> (String, usize) {
        let mut input = Input::default();
        input.apply(Edit::Insert(text.into()));
        edits.into_iter().for_each(|e| input.apply(e));
        (input.text().into(), input.cursor())
    }

    #[test]
    fn editing_keys_work() {
        use Edit::*;
        assert_eq!(after("git log", vec![Backspace]), ("git lo".into(), 6));
        assert_eq!(after("git log  ", vec![DeleteWord]), ("git ".into(), 4));
        assert_eq!(after("git log", vec![Left, Left, DeleteToStart]), ("og".into(), 0));
        assert_eq!(after("git log", vec![Home, Delete]), ("it log".into(), 0));
        assert_eq!(after("git log", vec![WordLeft, Insert("x".into())]), ("git xlog".into(), 5));
        assert_eq!(after("git log", vec![Home, WordRight]), ("git log".into(), 3));
        assert_eq!(after("git", vec![Home, Left, Backspace, End, Right, Delete]), ("git".into(), 3));
    }

    #[test]
    fn edits_arabic_by_letter() {
        assert_eq!(after("قمر", vec![Edit::Left, Edit::Backspace]), ("قر".into(), 2));
    }
}
