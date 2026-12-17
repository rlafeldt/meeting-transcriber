#[derive(Debug, Clone, PartialEq)]
struct Word {
    shown: String,
    compared: String,
}

fn words(text: &str) -> Vec<Word> {
    text.split_whitespace()
        .map(|shown| Word { shown: shown.into(), compared: comparable(shown) })
        .filter(|word| !word.compared.is_empty())
        .collect()
}

pub fn comparable(word: &str) -> String {
    word.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase()
}

fn begins_with(draft: &[Word], settled: &[Word]) -> bool {
    draft.len() >= settled.len() && draft.iter().zip(settled).all(|(a, b)| a.compared == b.compared)
}

fn agreed(a: &[Word], b: &[Word]) -> usize {
    a.iter().zip(b).take_while(|(x, y)| x.compared == y.compared).count()
}

#[derive(Debug, Default)]
pub struct Agreement {
    line: String,
    start_s: f32,
    settled: Vec<Word>,
    previous: Vec<Word>,
}

impl Agreement {
    pub fn show(&mut self, line: &str, start_s: f32, draft: &str) -> String {
        if line != self.line || start_s != self.start_s {
            *self = Self { line: line.into(), start_s, ..Self::default() };
        }
        let draft = words(draft);
        if draft.is_empty() {
            return join(&self.settled);
        }
        if begins_with(&draft, &self.settled) && begins_with(&self.previous, &self.settled) {
            let newly = self.settled.len()..agreed(&self.previous, &draft);
            self.settled.extend(self.previous[newly].iter().cloned());
        }
        let tail = &draft[self.settled.len().min(draft.len())..];
        let shown = join(&self.settled.iter().chain(tail).cloned().collect::<Vec<_>>());
        self.previous = draft;
        shown
    }
}

fn join(words: &[Word]) -> String {
    words.iter().map(|word| word.shown.as_str()).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_first_draft_is_shown_as_it_came() {
        let mut agreement = Agreement::default();
        assert_eq!(agreement.show("mic-1", 0.0, "Bom dia, Ana"), "Bom dia, Ana");
    }

    #[test]
    fn words_two_drafts_agree_on_stay_when_the_next_draft_disagrees() {
        let mut agreement = Agreement::default();
        agreement.show("mic-1", 0.0, "Bom dia, Ana");
        assert_eq!(agreement.show("mic-1", 0.0, "bom dia Ana Lima"), "Bom dia, Ana Lima");
        assert_eq!(agreement.show("mic-1", 0.0, "Bom tia, Ana Lima, tudo"), "Bom dia, Ana Lima, tudo");
    }

    #[test]
    fn agreement_grows_only_after_the_settled_words() {
        let mut agreement = Agreement::default();
        agreement.show("mic-1", 0.0, "Bom dia");
        agreement.show("mic-1", 0.0, "Bom dia Ana");
        agreement.show("mic-1", 0.0, "Bom tia Ana Lima");
        assert_eq!(agreement.show("mic-1", 0.0, "Bom tia Ana Lima"), "Bom dia Ana Lima");
        assert_eq!(agreement.show("mic-1", 0.0, "Bom dia Ana Lima chegou"), "Bom dia Ana Lima chegou");
        assert_eq!(agreement.show("mic-1", 0.0, "Bom dia Ana Lima chegou."), "Bom dia Ana Lima chegou");
        assert_eq!(agreement.show("mic-1", 0.0, "Bom"), "Bom dia Ana Lima chegou");
    }

    #[test]
    fn an_empty_draft_keeps_the_settled_words_and_counts_for_nothing() {
        let mut agreement = Agreement::default();
        agreement.show("mic-1", 0.0, "Bom dia Ana");
        assert_eq!(agreement.show("mic-1", 0.0, ""), "");
        assert_eq!(agreement.show("mic-1", 0.0, "Bom dia Ana Lima"), "Bom dia Ana Lima");
        assert_eq!(agreement.show("mic-1", 0.0, ""), "Bom dia Ana");
        assert_eq!(agreement.show("mic-1", 0.0, "Bom tia Rui"), "Bom dia Ana");
    }

    #[test]
    fn a_line_whose_audio_now_starts_elsewhere_starts_over() {
        let mut agreement = Agreement::default();
        agreement.show("mic-1", 4.0, "Bom dia Ana");
        agreement.show("mic-1", 4.0, "Bom dia Ana");
        assert_eq!(agreement.show("mic-1", 3.2, "Oi, bom dia"), "Oi, bom dia");
        assert_eq!(agreement.show("mic-1", 3.2, ""), "");
    }

    #[test]
    fn a_new_sentence_starts_with_nothing_settled() {
        let mut agreement = Agreement::default();
        agreement.show("mic-1", 0.0, "Bom dia");
        agreement.show("mic-1", 0.0, "Bom dia");
        assert_eq!(agreement.show("mic-2", 0.0, "Tudo bem?"), "Tudo bem?");
        assert_eq!(agreement.show("mic-2", 0.0, ""), "");
    }
}
