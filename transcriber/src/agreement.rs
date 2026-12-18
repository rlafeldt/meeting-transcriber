#[derive(Debug, Clone)]
struct Word {
    shown: String,
    compared: String,
}

impl PartialEq for Word {
    fn eq(&self, other: &Self) -> bool {
        self.compared == other.compared
    }
}

fn words(text: &str) -> Vec<Word> {
    let mut words: Vec<Word> = Vec::new();
    let mut symbols_before = String::new();
    for token in text.split_whitespace() {
        let compared = comparable(token);
        if !compared.is_empty() {
            words.push(Word { shown: format!("{symbols_before}{token}"), compared });
            symbols_before.clear();
        } else if let Some(word) = words.last_mut() {
            word.shown = format!("{} {token}", word.shown);
        } else {
            symbols_before = format!("{symbols_before}{token} ");
        }
    }
    words
}

pub fn compared_words(text: &str) -> Vec<String> {
    words(text).into_iter().map(|word| word.compared).collect()
}

fn comparable(word: &str) -> String {
    word.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase()
}

pub fn agreed<T: PartialEq>(a: &[T], b: &[T]) -> usize {
    a.iter().zip(b).take_while(|(x, y)| x == y).count()
}

const ANCHOR_WORDS: usize = 2;
const ANCHOR_REACH: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    BeginsWithSettled,
    Anchored,
    Cut,
}

fn after_anchor(draft: &[Word], settled: &[Word]) -> Option<usize> {
    let anchor = &settled[settled.len().saturating_sub(ANCHOR_WORDS)..];
    let expected = settled.len() - anchor.len();
    let lined_up_before = |at: usize| settled[..expected].iter().rev().zip(draft[..at].iter().rev()).take_while(|(a, b)| a == b).count();
    (0..=ANCHOR_REACH)
        .flat_map(|shift| [expected.checked_sub(shift), Some(expected + shift)])
        .flatten()
        .enumerate()
        .filter(|&(_, at)| draft.get(at..at + anchor.len()) == Some(anchor))
        .max_by_key(|&(nearness, at)| (lined_up_before(at), std::cmp::Reverse(nearness)))
        .map(|(_, at)| at + anchor.len())
}

#[derive(Debug, Default)]
pub struct Agreement {
    line: u64,
    start_s: f32,
    settled: Vec<Word>,
    previous: Vec<Word>,
    showing_text: bool,
}

impl Agreement {
    pub fn shows_text(&self, line: u64, start_s: f32) -> bool {
        line == self.line && start_s == self.start_s && self.showing_text
    }

    pub fn show(&mut self, line: u64, start_s: f32, draft: &str) -> (String, Option<Fit>) {
        if line != self.line || start_s != self.start_s {
            *self = Self { line, start_s, ..Self::default() };
        }
        let draft = words(draft);
        if draft.is_empty() {
            self.showing_text = !self.settled.is_empty();
            return (join(&self.settled), None);
        }
        let had_settled = !self.settled.is_empty();
        let (tail_from, fit) = if draft.starts_with(&self.settled) {
            if self.previous.starts_with(&self.settled) {
                let newly = self.settled.len()..agreed(&self.previous, &draft);
                self.settled.extend(self.previous[newly].iter().cloned());
            }
            (self.settled.len(), Fit::BeginsWithSettled)
        } else {
            match after_anchor(&draft, &self.settled) {
                Some(from) => (from, Fit::Anchored),
                None => (self.settled.len().min(draft.len()), Fit::Cut),
            }
        };
        let shown = join(self.settled.iter().chain(&draft[tail_from..]));
        self.previous = draft;
        self.showing_text = !shown.is_empty();
        (shown, had_settled.then_some(fit))
    }
}

fn join<'a>(words: impl IntoIterator<Item = &'a Word>) -> String {
    words.into_iter().map(|word| word.shown.as_str()).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_first_draft_is_shown_as_it_came() {
        let mut agreement = Agreement::default();
        assert_eq!(agreement.show(1, 0.0, "Bom dia, Ana").0, "Bom dia, Ana");
    }

    #[test]
    fn symbols_standing_alone_stay_on_screen_with_the_word_beside_them() {
        let mut agreement = Agreement::default();
        assert_eq!(agreement.show(1, 0.0, "— Ana & Rui: 50 % ...").0, "— Ana & Rui: 50 % ...");
        assert_eq!(compared_words("— Ana & Rui: 50 % ..."), ["ana", "rui", "50"]);
    }

    #[test]
    fn words_two_drafts_agree_on_stay_when_the_next_draft_disagrees() {
        let mut agreement = Agreement::default();
        agreement.show(1, 0.0, "Bom dia, Ana");
        assert_eq!(agreement.show(1, 0.0, "bom dia Ana Lima").0, "Bom dia, Ana Lima");
        assert_eq!(agreement.show(1, 0.0, "Bom tia, Ana Lima, tudo").0, "Bom dia, Ana Lima, tudo");
    }

    #[test]
    fn agreement_grows_only_after_the_settled_words() {
        let mut agreement = Agreement::default();
        agreement.show(1, 0.0, "Bom dia");
        agreement.show(1, 0.0, "Bom dia Ana");
        agreement.show(1, 0.0, "Bom tia Ana Lima");
        assert_eq!(agreement.show(1, 0.0, "Bom tia Ana Lima").0, "Bom dia Ana Lima");
        assert_eq!(agreement.show(1, 0.0, "Bom dia Ana Lima chegou").0, "Bom dia Ana Lima chegou");
        assert_eq!(agreement.show(1, 0.0, "Bom dia Ana Lima chegou.").0, "Bom dia Ana Lima chegou");
        assert_eq!(agreement.show(1, 0.0, "Bom").0, "Bom dia Ana Lima chegou");
    }

    #[test]
    fn an_empty_draft_keeps_the_settled_words_and_counts_for_nothing() {
        let mut agreement = Agreement::default();
        agreement.show(1, 0.0, "Bom dia Ana");
        assert_eq!(agreement.show(1, 0.0, "").0, "");
        assert_eq!(agreement.show(1, 0.0, "Bom dia Ana Lima").0, "Bom dia Ana Lima");
        assert_eq!(agreement.show(1, 0.0, "").0, "Bom dia Ana");
        assert_eq!(agreement.show(1, 0.0, "Bom tia Rui").0, "Bom dia Ana");
    }

    fn settled_bom_dia_ana() -> Agreement {
        let mut agreement = Agreement::default();
        agreement.show(1, 0.0, "Bom dia, Ana");
        agreement.show(1, 0.0, "bom dia Ana Lima");
        agreement
    }

    #[test]
    fn a_draft_that_begins_with_the_settled_words_continues_right_after_them() {
        let mut agreement = settled_bom_dia_ana();
        let shown = agreement.show(1, 0.0, "Bom dia Ana Lima chegou");
        assert_eq!(shown, ("Bom dia, Ana Lima chegou".into(), Some(Fit::BeginsWithSettled)));
    }

    #[test]
    fn a_draft_with_an_added_leading_word_continues_after_the_last_two_settled_words() {
        let mut agreement = settled_bom_dia_ana();
        let shown = agreement.show(1, 0.0, "Oi, bom dia Ana Lima chegou");
        assert_eq!(shown, ("Bom dia, Ana Lima chegou".into(), Some(Fit::Anchored)));
    }

    #[test]
    fn a_draft_missing_a_leading_word_continues_after_the_last_two_settled_words() {
        let mut agreement = settled_bom_dia_ana();
        let shown = agreement.show(1, 0.0, "dia Ana Lima chegou");
        assert_eq!(shown, ("Bom dia, Ana Lima chegou".into(), Some(Fit::Anchored)));
    }

    #[test]
    fn repeated_settled_words_continue_where_the_most_settled_words_line_up() {
        let mut agreement = Agreement::default();
        agreement.show(1, 0.0, "não não não");
        agreement.show(1, 0.0, "não não não");
        let shown = agreement.show(1, 0.0, "é não não não sei");
        assert_eq!(shown, ("não não não sei".into(), Some(Fit::Anchored)));
        let mut agreement = Agreement::default();
        agreement.show(1, 0.0, "Bom dia, bom dia");
        agreement.show(1, 0.0, "bom dia bom dia");
        let shown = agreement.show(1, 0.0, "Oi, bom dia, bom dia, pessoal");
        assert_eq!(shown, ("Bom dia, bom dia pessoal".into(), Some(Fit::Anchored)));
    }

    #[test]
    fn a_draft_without_the_last_two_settled_words_is_cut_at_the_settled_count() {
        let mut agreement = settled_bom_dia_ana();
        let shown = agreement.show(1, 0.0, "Boa tarde, Rui chegou");
        assert_eq!(shown, ("Bom dia, Ana chegou".into(), Some(Fit::Cut)));
    }

    #[test]
    fn the_last_two_settled_words_more_than_two_places_away_do_not_move_the_cut() {
        let mut agreement = Agreement::default();
        agreement.show(1, 0.0, "Eu vi a casa");
        assert_eq!(agreement.show(1, 0.0, "Eu vi a praia").0, "Eu vi a praia");
        let shown = agreement.show(1, 0.0, "Ontem eu fui ver a casa e vi a praia");
        assert_eq!(shown, ("Eu vi a ver a casa e vi a praia".into(), Some(Fit::Cut)));
    }

    #[test]
    fn only_drafts_after_something_settled_say_how_they_fit() {
        let mut agreement = Agreement::default();
        assert_eq!(agreement.show(1, 0.0, "Bom dia").1, None);
        assert_eq!(agreement.show(1, 0.0, "Bom dia Ana").1, None);
        assert_eq!(agreement.show(1, 0.0, "").1, None);
        assert_eq!(agreement.show(1, 0.0, "Bom dia Ana").1, Some(Fit::BeginsWithSettled));
    }

    #[test]
    fn a_line_whose_audio_now_starts_elsewhere_starts_over() {
        let mut agreement = Agreement::default();
        agreement.show(1, 4.0, "Bom dia Ana");
        agreement.show(1, 4.0, "Bom dia Ana");
        assert_eq!(agreement.show(1, 3.2, "Oi, bom dia").0, "Oi, bom dia");
        assert_eq!(agreement.show(1, 3.2, "").0, "");
    }

    #[test]
    fn a_new_sentence_starts_with_nothing_settled() {
        let mut agreement = Agreement::default();
        agreement.show(1, 0.0, "Bom dia");
        agreement.show(1, 0.0, "Bom dia");
        assert_eq!(agreement.show(2, 0.0, "Tudo bem?").0, "Tudo bem?");
        assert_eq!(agreement.show(2, 0.0, "").0, "");
    }
}
