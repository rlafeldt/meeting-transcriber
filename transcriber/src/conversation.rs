use crate::Track;
use crate::speakers::{GROUPED_AS_ONE_VOICE, Spoken, average, group};
use crate::store::{Line, seconds_by_name};
use crate::voice::likeness;
use crate::voices::Voices;

const CALL_IF_OTHERS_SPEAK: f32 = 0.1;
const CLEARLY_ONE_VOICE: f32 = 0.8;
const LONGEST_NAME: usize = 60;

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Relabel {
    pub id: String,
    pub speaker: String,
}

#[derive(Clone)]
struct Entry {
    line: Line,
    print: Option<Vec<f32>>,
    given: Option<String>,
    arrival: usize,
}

struct Person {
    track: Track,
    entries: Vec<usize>,
    print: Option<Vec<f32>>,
    name: Option<String>,
    is_me: bool,
}

#[derive(Clone)]
pub struct Conversation {
    my_name: String,
    other_name: String,
    voices: Voices,
    entries: Vec<Entry>,
    alike_to_earlier_arrivals: Vec<Vec<f32>>,
    unnamed: Vec<String>,
    in_meeting: Vec<String>,
    only_other_in_meeting: Option<String>,
}

impl Conversation {
    pub fn new(my_name: &str, other_name: &str, voices: Voices) -> Self {
        Self {
            my_name: my_name.into(),
            other_name: other_name.into(),
            voices,
            entries: Vec::new(),
            alike_to_earlier_arrivals: Vec::new(),
            unnamed: Vec::new(),
            in_meeting: Vec::new(),
            only_other_in_meeting: None,
        }
    }

    pub fn lines(&self) -> Vec<&Line> {
        self.entries.iter().map(|e| &e.line).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn unnamed(&self) -> &[String] {
        &self.unnamed
    }

    pub fn known_names(&self) -> Vec<String> {
        let mut names = self.in_meeting.clone();
        for name in self.voices.names() {
            if !names.contains(&name) {
                names.push(name);
            }
        }
        names
    }

    pub fn in_meeting(&mut self, names: &[String], only_other: Option<&str>) -> Vec<Relabel> {
        let named = |name: &str| Some(clean_name(name)).filter(|name| !name.is_empty());
        self.in_meeting = names.iter().filter_map(|name| named(name)).collect();
        self.only_other_in_meeting = only_other.and_then(named);
        self.relabel()
    }

    pub fn latest_speaker(&self, track: Track) -> String {
        let default = if track == Track::Mic { &self.my_name } else { &self.other_name };
        let latest = self.entries.iter().rev().find(|e| e.line.track == track);
        latest.map_or(default, |e| &e.line.speaker).clone()
    }

    pub fn add(&mut self, line: Line, print: Option<Vec<f32>>) -> (String, Vec<Relabel>) {
        let id = line.id.clone();
        let arrival = self.alike_to_earlier_arrivals.len();
        let mut alike = vec![0.0; arrival];
        for earlier in &self.entries {
            if let (Some(theirs), Some(mine)) = (&earlier.print, &print) {
                alike[earlier.arrival] = likeness(theirs, mine);
            }
        }
        self.alike_to_earlier_arrivals.push(alike);
        let at = self.entries.partition_point(|e| e.line.start_s <= line.start_s);
        self.entries.insert(at, Entry { line: Line { speaker: String::new(), ..line }, print, given: None, arrival });
        let mut changes = self.relabel();
        let mine = changes.iter().position(|change| change.id == id);
        (mine.map(|at| changes.remove(at).speaker).unwrap_or_default(), changes)
    }

    pub fn rename(&mut self, line_id: &str, to: &str) -> Vec<Relabel> {
        let to = clean_name(to);
        let said_by = self.entries.iter().find(|e| e.line.id == line_id).map(|e| e.line.speaker.clone());
        let Some(from) = said_by.filter(|_| !to.is_empty() && !self.unnamed.contains(&to)) else { return Vec::new() };
        for entry in self.entries.iter_mut().filter(|e| e.line.speaker == from) {
            entry.given = Some(to.clone());
        }
        self.relabel()
    }

    pub fn voices_learned(&self) -> Voices {
        let mut voices = self.voices.clone();
        for person in self.people() {
            let Some(print) = &person.print else { continue };
            if let Some(name) = self.given_name(&person.entries) {
                voices.learn(&name, print, self.seconds(&person.entries));
            }
        }
        if let Some((print, seconds)) = self.my_voice_on_this_call() {
            let name = self.given_name(&self.on(Track::Mic, |_| true));
            voices.learn(name.as_deref().unwrap_or(&self.my_name), &print, seconds);
        }
        voices
    }

    fn my_voice_on_this_call(&self) -> Option<(Vec<f32>, f32)> {
        if !self.is_a_call() {
            return None;
        }
        let heard = self.voices_on(Track::Mic);
        let spoken: f32 = heard.iter().map(|entries| self.seconds(entries)).sum();
        let main = heard.first()?;
        let print = self.print_of(main);
        let echo = self.voices_on(Track::System).iter().any(|other| likeness(&self.print_of(other), &print) >= GROUPED_AS_ONE_VOICE);
        (!echo && self.seconds(main) >= spoken * CLEARLY_ONE_VOICE).then(|| (print, self.seconds(main)))
    }

    fn relabel(&mut self) -> Vec<Relabel> {
        let mut people = self.people();
        people.sort_by_key(|p| p.entries[0]);
        let others = people.iter().filter(|p| !p.is_me).count();
        let mut changes = Vec::new();
        let mut number = 0;
        self.unnamed.clear();
        for person in people {
            if !person.is_me {
                number += 1;
            }
            let label = match person.name {
                Some(name) => name,
                None => {
                    let alone = others == 1 && person.track == Track::System;
                    let label = if alone { self.other_name.clone() } else { format!("Person {number}") };
                    self.unnamed.push(label.clone());
                    label
                }
            };
            for i in person.entries {
                let line = &mut self.entries[i].line;
                if line.speaker != label {
                    line.speaker = label.clone();
                    changes.push(Relabel { id: line.id.clone(), speaker: label.clone() });
                }
            }
        }
        changes
    }

    fn people(&self) -> Vec<Person> {
        let is_a_call = self.is_a_call();
        let mut people = Vec::new();
        for track in Track::ALL {
            let everyone = self.on(track, |_| true);
            if everyone.is_empty() {
                continue;
            }
            if track == Track::Mic && is_a_call {
                let name = self.given_name(&everyone).unwrap_or_else(|| self.my_name.clone());
                people.push(Person { track, entries: everyone, print: None, name: Some(name), is_me: true });
                continue;
            }
            let voices = self.voices_on(track);
            let only_me = track == Track::Mic && voices.len() <= 1;
            for entries in voices {
                let print = self.print_of(&entries);
                let name = self
                    .given_name(&entries)
                    .or_else(|| self.voices.recognise(&print).map(String::from))
                    .or_else(|| only_me.then(|| self.my_name.clone()));
                let is_me = only_me || name.as_deref() == Some(&self.my_name);
                people.push(Person { track, entries, print: Some(print), name, is_me });
            }
            let unprinted = self.on(track, |e| e.print.is_none());
            if !unprinted.is_empty() {
                let name = self.given_name(&unprinted).or_else(|| (track == Track::Mic).then(|| self.my_name.clone()));
                let is_me = track == Track::Mic || name.as_deref() == Some(&self.my_name);
                people.push(Person { track, entries: unprinted, print: None, name, is_me });
            }
        }
        self.name_the_only_other(&mut people);
        people
    }

    fn name_the_only_other(&self, people: &mut [Person]) {
        let Some(name) = &self.only_other_in_meeting else { return };
        let mut others = people.iter_mut().filter(|p| !p.is_me);
        if let (Some(other), None) = (others.next(), others.next())
            && other.track == Track::System
            && other.name.is_none()
            && *name != self.my_name
        {
            other.name = Some(name.clone());
        }
    }

    fn is_a_call(&self) -> bool {
        let others = self.seconds(&self.on(Track::System, |_| true));
        others > 0.0 && others >= CALL_IF_OTHERS_SPEAK * self.entries.iter().map(|e| e.line.speech_s).sum::<f32>()
    }

    fn on(&self, track: Track, wanted: impl Fn(&Entry) -> bool) -> Vec<usize> {
        (0..self.entries.len()).filter(|i| self.entries[*i].line.track == track && wanted(&self.entries[*i])).collect()
    }

    fn voices_on(&self, track: Track) -> Vec<Vec<usize>> {
        let printed = self.on(track, |e| e.print.is_some());
        let mut voices: Vec<Vec<usize>> = Vec::new();
        let alike = |a: usize, b: usize| {
            let (a, b) = (self.entries[printed[a]].arrival, self.entries[printed[b]].arrival);
            self.alike_to_earlier_arrivals[a.max(b)][a.min(b)]
        };
        for (entry, voice) in printed.iter().zip(group(&self.spoken(&printed), &alike)) {
            voices.resize_with(voices.len().max(voice + 1), Vec::new);
            voices[voice].push(*entry);
        }
        voices
    }

    fn spoken(&self, entries: &[usize]) -> Vec<Spoken<'_>> {
        entries
            .iter()
            .filter_map(|i| {
                let entry = &self.entries[*i];
                entry.print.as_deref().map(|print| Spoken { print, speech_s: entry.line.speech_s })
            })
            .collect()
    }

    fn print_of(&self, entries: &[usize]) -> Vec<f32> {
        average(self.spoken(entries).iter())
    }

    fn seconds(&self, entries: &[usize]) -> f32 {
        entries.iter().map(|i| self.entries[*i].line.speech_s).sum()
    }

    fn given_name(&self, entries: &[usize]) -> Option<String> {
        let named = entries.iter().map(|i| &self.entries[*i]);
        let votes = seconds_by_name(named.filter_map(|e| e.given.as_deref().map(|name| (name, e.line.speech_s))));
        votes.into_iter().max_by(|a, b| a.1.total_cmp(&b.1)).map(|(name, _)| name.to_string())
    }
}

fn clean_name(name: &str) -> String {
    let plain: String = name.chars().map(|c| if c.is_control() || "\":<>\\[]".contains(c) { ' ' } else { c }).collect();
    plain.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(LONGEST_NAME).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANA: [f32; 3] = [1.0, 0.0, 0.0];
    const RUI: [f32; 3] = [0.0, 1.0, 0.0];
    const ME: [f32; 3] = [0.0, 0.0, 1.0];

    struct Call {
        conversation: Conversation,
        at: f32,
    }

    impl Call {
        fn with(voices: Voices) -> Self {
            Self { conversation: Conversation::new("Me", "Other side", voices), at: 0.0 }
        }

        fn say(&mut self, track: Track, print: [f32; 3], speech_s: f32) -> Vec<Relabel> {
            self.at += speech_s;
            let line = Line {
                id: format!("{}", self.at),
                track,
                start_s: self.at,
                speaker: String::new(),
                text: "x".into(),
                speech_s,
            };
            self.conversation.add(line, Some(print.to_vec())).1
        }

        fn rename(&mut self, from: &str, to: &str) {
            let line = self.conversation.lines().into_iter().find(|l| l.speaker == from).unwrap().id.clone();
            self.conversation.rename(&line, to);
        }

        fn speakers(&self) -> Vec<String> {
            self.conversation.lines().into_iter().map(|l| l.speaker.clone()).collect()
        }
    }

    #[test]
    fn one_other_voice_is_the_other_side_until_a_second_one_speaks() {
        let mut call = Call::with(Voices::default());
        call.say(Track::Mic, ME, 5.0);
        call.say(Track::System, ANA, 5.0);
        assert_eq!(call.speakers(), ["Me", "Other side"]);
        let earlier_lines_renamed = call.say(Track::System, RUI, 5.0);
        assert_eq!(call.speakers(), ["Me", "Person 1", "Person 2"]);
        assert_eq!(earlier_lines_renamed.len(), 1);
    }

    #[test]
    fn naming_one_person_renames_past_and_future_lines_and_keeps_other_numbers() {
        let mut call = Call::with(Voices::default());
        call.say(Track::System, ANA, 5.0);
        call.say(Track::System, RUI, 5.0);
        call.rename("Person 1", "  Ana: \n Lima ");
        call.say(Track::System, ANA, 5.0);
        assert_eq!(call.speakers(), ["Ana Lima", "Person 2", "Ana Lima"]);
        assert_eq!(call.conversation.unnamed(), ["Person 2"]);
    }

    #[test]
    fn a_named_voice_is_recognised_on_the_next_call() {
        let mut first = Call::with(Voices::default());
        first.say(Track::System, ANA, 8.0);
        first.rename("Other side", "Ana");
        let mut second = Call::with(first.conversation.voices_learned());
        second.say(Track::System, ANA, 5.0);
        second.say(Track::System, RUI, 5.0);
        assert_eq!(second.speakers(), ["Ana", "Person 2"]);
    }

    #[test]
    fn correcting_a_name_does_not_leave_the_first_one_behind() {
        let mut call = Call::with(Voices::default());
        call.say(Track::System, ANA, 8.0);
        call.rename("Other side", "Anna");
        call.rename("Anna", "Ana");
        assert_eq!(call.conversation.voices_learned().names(), ["Ana"]);
    }

    #[test]
    fn my_voice_is_learned_on_calls_and_picked_out_in_a_room() {
        let mut call = Call::with(Voices::default());
        call.say(Track::Mic, ME, 20.0);
        call.say(Track::System, ANA, 10.0);
        let mut room = Call::with(call.conversation.voices_learned());
        room.say(Track::Mic, RUI, 5.0);
        room.say(Track::Mic, ME, 5.0);
        assert_eq!(room.speakers(), ["Person 1", "Me"]);
    }

    #[test]
    fn a_name_goes_to_whoever_said_the_line_even_after_their_label_changed() {
        let mut call = Call::with(Voices::default());
        call.say(Track::System, ANA, 5.0);
        let anas_line = call.conversation.lines()[0].id.clone();
        call.say(Track::System, RUI, 5.0);
        call.conversation.rename(&anas_line, "Ana");
        assert_eq!(call.speakers(), ["Ana", "Person 2"]);
        assert!(call.conversation.rename("no such line", "Rui").is_empty());
    }

    #[test]
    fn using_my_real_name_on_a_call_keeps_the_other_side_and_still_learns_my_voice() {
        let mut call = Call::with(Voices::default());
        call.say(Track::Mic, ME, 20.0);
        call.say(Track::System, ANA, 10.0);
        call.rename("Me", "Maria");
        assert_eq!(call.speakers(), ["Maria", "Other side"]);
        assert_eq!(call.conversation.voices_learned().names(), ["Maria"]);

        let mut room = Call::with(Voices::default());
        room.say(Track::Mic, ME, 60.0);
        room.say(Track::System, ANA, 2.0);
        room.rename("Me", "Maria");
        assert_eq!(room.speakers(), ["Maria", "Other side"]);
    }

    #[test]
    fn an_echo_of_the_other_side_is_not_learned_as_my_voice() {
        let mut call = Call::with(Voices::default());
        call.say(Track::Mic, ANA, 20.0);
        call.say(Track::System, ANA, 20.0);
        assert!(call.conversation.voices_learned().names().is_empty());
    }

    #[test]
    fn the_only_other_person_in_the_meeting_names_the_only_other_voice() {
        let mut call = Call::with(Voices::default());
        call.say(Track::Mic, ME, 20.0);
        call.say(Track::System, ANA, 8.0);
        let renamed = call.conversation.in_meeting(&["Ana Lima".into()], Some("Ana Lima"));
        assert_eq!(renamed, [Relabel { id: "28".into(), speaker: "Ana Lima".into() }]);
        assert!(call.conversation.unnamed().is_empty());

        call.say(Track::System, RUI, 5.0);
        assert_eq!(call.speakers(), ["Me", "Person 1", "Person 2"]);
    }

    #[test]
    fn the_name_in_the_meeting_is_not_for_someone_in_my_room_and_never_my_own() {
        let mut call = Call::with(Voices::default());
        call.say(Track::Mic, ME, 20.0);
        call.say(Track::System, ANA, 10.0);
        let mut room = Call::with(call.conversation.voices_learned());
        room.say(Track::Mic, RUI, 5.0);
        room.say(Track::Mic, ME, 5.0);
        room.conversation.in_meeting(&["Ana Lima".into()], Some("Ana Lima"));
        assert_eq!(room.speakers(), ["Person 1", "Me"]);

        call.conversation.in_meeting(&["Me".into()], Some("Me"));
        assert_eq!(call.speakers(), ["Me", "Other side"]);
    }

    #[test]
    fn a_name_the_other_side_chose_in_the_meeting_is_never_saved_as_a_voice() {
        let mut earlier = Call::with(Voices::default());
        earlier.say(Track::System, ANA, 8.0);
        earlier.rename("Other side", "Ana Lima");
        let saved = earlier.conversation.voices_learned();

        let mut call = Call::with(saved.clone());
        call.say(Track::Mic, ME, 20.0);
        call.say(Track::System, RUI, 8.0);
        call.conversation.in_meeting(&["Ana Lima".into()], Some("Ana Lima"));
        assert_eq!(call.speakers(), ["Me", "Ana Lima"]);
        let after = call.conversation.voices_learned();
        assert_eq!(after.names(), ["Ana Lima", "Me"]);
        assert_eq!(after.recognise(&RUI), None);
        assert_eq!(after.recognise(&ANA), Some("Ana Lima"));
    }

    #[test]
    fn confirming_the_name_read_from_the_meeting_saves_the_voice_under_it() {
        let mut call = Call::with(Voices::default());
        call.say(Track::Mic, ME, 20.0);
        call.say(Track::System, ANA, 8.0);
        call.conversation.in_meeting(&["Ana Lima".into()], Some("Ana Lima"));
        assert_eq!(call.conversation.voices_learned().recognise(&ANA), None);
        call.rename("Ana Lima", "Ana Lima");
        assert_eq!(call.speakers(), ["Me", "Ana Lima"]);
        assert_eq!(call.conversation.voices_learned().recognise(&ANA), Some("Ana Lima"));
    }

    #[test]
    fn confirming_a_placeholder_label_saves_no_voice_under_it() {
        let mut call = Call::with(Voices::default());
        call.say(Track::System, ANA, 8.0);
        call.rename("Other side", "Other side");
        call.say(Track::System, RUI, 8.0);
        call.rename("Person 2", "Person 2");
        call.rename("Person 1", "Person 2");
        assert_eq!(call.speakers(), ["Person 1", "Person 2"]);
        assert_eq!(call.conversation.unnamed(), ["Person 1", "Person 2"]);
        assert!(call.conversation.voices_learned().names().is_empty());
    }

    #[test]
    fn a_name_i_gave_or_a_voice_i_saved_wins_over_the_name_in_the_meeting() {
        let mut first = Call::with(Voices::default());
        first.say(Track::System, ANA, 8.0);
        first.conversation.in_meeting(&["Ana Lima".into()], Some("Ana Lima"));
        first.rename("Ana Lima", "Ana");
        assert_eq!(first.speakers(), ["Ana"]);

        let mut second = Call::with(first.conversation.voices_learned());
        second.say(Track::System, ANA, 8.0);
        second.conversation.in_meeting(&["Ana Lima".into()], Some("Ana Lima"));
        assert_eq!(second.speakers(), ["Ana"]);
    }

    #[test]
    fn people_in_the_meeting_are_offered_as_names_before_saved_voices() {
        let mut earlier = Call::with(Voices::default());
        earlier.say(Track::System, RUI, 8.0);
        earlier.rename("Other side", "Rui");
        let mut call = Call::with(earlier.conversation.voices_learned());
        call.conversation.in_meeting(&["Ana Lima".into(), " Rui ".into(), "\n".into()], None);
        assert_eq!(call.conversation.known_names(), ["Ana Lima", "Rui"]);
    }

    #[test]
    fn a_notification_sound_does_not_turn_a_room_into_a_call() {
        let mut room = Call::with(Voices::default());
        room.say(Track::Mic, ANA, 30.0);
        room.say(Track::Mic, RUI, 30.0);
        room.say(Track::System, ME, 1.0);
        assert_eq!(room.speakers()[..2], ["Person 1", "Person 2"]);
    }
}
