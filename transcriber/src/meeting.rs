use crate::windows::{self, Element};

pub const ZOOM: &str = "us.zoom.xos";
const ZOOM_MEETING_WINDOW: &str = "zm.meeting.window.main";
const ZOOM_PARTICIPANTS_BUTTON: &str = "participant";
const DEPTH_OF_A_MEETING_WINDOW: usize = 5;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Reading {
    pub others: Vec<String>,
    pub zoom_says_which_one_is_me: bool,
    pub people: Option<usize>,
}

pub fn read(my_name: &str) -> Option<Reading> {
    let depth = |window: &Element| if window.identifier == ZOOM_MEETING_WINDOW { DEPTH_OF_A_MEETING_WINDOW } else { 1 };
    let read = windows::of_app(ZOOM, depth);
    if read.cut_short {
        return None;
    }
    zoom(&read.windows, my_name)
}

pub fn zoom(windows: &[Element], my_name: &str) -> Option<Reading> {
    let meeting = windows.iter().find(|window| window.identifier == ZOOM_MEETING_WINDOW)?;
    let inside = meeting.all();
    let mut names: Vec<&str> = Vec::new();
    for name in inside.iter().filter_map(|element| zoom_tile(element)) {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let signed_in_as = |name: &&str| {
        let profile = format!("Zoom, {name}, ");
        windows.iter().flat_map(|window| &window.children).any(|element| element.description.starts_with(&profile))
    };
    let signed_in = names.iter().copied().filter(signed_in_as).max_by_key(|name| name.len());
    let me = signed_in.or_else(|| only_one_called(&names, my_name));
    names.retain(|name| Some(*name) != me);
    let people = inside.iter().find(|element| element.identifier == ZOOM_PARTICIPANTS_BUTTON).and_then(|button| counted(&button.description));
    Some(Reading { others: names.into_iter().map(String::from).collect(), zoom_says_which_one_is_me: signed_in.is_some(), people })
}

fn zoom_tile(element: &Element) -> Option<&str> {
    if element.role != "AXTabGroup" {
        return None;
    }
    let named = |button: &&Element| {
        let name = &button.description;
        button.role == "AXButton" && !name.is_empty() && element.description.strip_prefix(name.as_str()).is_some_and(|rest| rest.starts_with(", "))
    };
    element.children.iter().find(named).map(|button| button.description.as_str())
}

fn only_one_called<'a>(names: &[&'a str], my_name: &str) -> Option<&'a str> {
    let mine = my_name.to_lowercase();
    let is_mine = |name: &&&str| {
        let name = name.to_lowercase();
        name == mine || name.strip_prefix(&mine).is_some_and(|rest| rest.starts_with(' '))
    };
    let mut matching = names.iter().filter(is_mine);
    match (matching.next(), matching.next()) {
        (Some(name), None) => Some(name),
        _ => None,
    }
}

fn counted(description: &str) -> Option<usize> {
    let words: Vec<&str> = description.split(|c: char| c.is_whitespace() || c == ',').filter(|word| !word.is_empty()).collect();
    words.windows(2).find_map(|pair| pair[1].to_lowercase().starts_with("participa").then(|| pair[0].parse().ok()).flatten())
}

#[derive(Debug, Default)]
pub struct Roster {
    names: Vec<String>,
    the_other_of_a_pair: Option<String>,
    seen_as_a_group: bool,
}

impl Roster {
    pub fn saw(&mut self, reading: &Reading) -> bool {
        let before = (self.names.len(), self.only_other().map(String::from));
        for name in &reading.others {
            if !self.names.contains(name) {
                self.names.push(name.clone());
            }
        }
        let others_for_sure = reading.zoom_says_which_one_is_me.then_some(reading.others.as_slice());
        self.seen_as_a_group |= reading.people.is_some_and(|people| people > 2) || others_for_sure.is_some_and(|others| others.len() > 1);
        if let (Some([other]), Some(2)) = (others_for_sure, reading.people) {
            let someone_else = self.the_other_of_a_pair.as_ref().is_some_and(|earlier| earlier != other);
            self.seen_as_a_group |= someone_else;
            self.the_other_of_a_pair = Some(other.clone());
        }
        before != (self.names.len(), self.only_other().map(String::from))
    }

    pub fn names(&self) -> &[String] {
        &self.names
    }

    pub fn only_other(&self) -> Option<&str> {
        self.the_other_of_a_pair.as_deref().filter(|_| !self.seen_as_a_group)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::windows::from_outline;

    fn zoom_call(tiles: &[&str], counted: usize, signed_in_as: Option<&str>) -> Vec<Element> {
        let mut outline = String::from("AXWindow  t=Zoom Meeting | id=zm.meeting.window.main\n");
        for name in tiles {
            outline += &format!(" AXTabGroup  d={name}, Computer audio muted\n  AXButton  d={name}\n");
        }
        outline += " AXButton  d=Unmute my audio | id=audio\n";
        outline += " AXButton  d=End | id=leave\n";
        outline += &format!(" AXButton  d=Open participants panel, closed, {counted} participants | id=participant\n");
        outline += " AXButton  d=Ana Lima's Zoom Meeting | id=MeetingTopBarInfoButton\n";
        outline += "AXWindow  t=Zoom Workplace\n";
        if let Some(name) = signed_in_as {
            outline += &format!(" AXButton  d=Zoom, {name}, In a Zoom Meeting, Basic account\n");
        }
        outline += " AXButton  d=Search (⌘E)  ⌘E\n";
        from_outline(&outline)
    }

    fn names(others: &[&str]) -> Vec<String> {
        others.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn alone_in_a_zoom_meeting_there_is_nobody_to_name() {
        let reading = zoom(&zoom_call(&["Ana Lima"], 1, Some("Ana Lima")), "Me").unwrap();
        assert_eq!(reading, Reading { others: Vec::new(), zoom_says_which_one_is_me: true, people: Some(1) });
        let mut roster = Roster::default();
        assert!(!roster.saw(&reading));
        assert_eq!(roster.only_other(), None);
    }

    #[test]
    fn the_one_other_person_in_a_zoom_meeting_is_the_other_side() {
        let reading = zoom(&zoom_call(&["Rui Sá", "Ana Lima"], 2, Some("Ana Lima")), "Me").unwrap();
        assert_eq!(reading.others, ["Rui Sá"]);
        let mut roster = Roster::default();
        assert!(roster.saw(&reading));
        assert!(!roster.saw(&reading));
        assert_eq!(roster.only_other(), Some("Rui Sá"));
    }

    #[test]
    fn a_name_with_a_comma_is_read_whole() {
        let reading = zoom(&zoom_call(&["Sá, Rui (Acme)", "Ana Lima"], 2, Some("Ana Lima")), "Me").unwrap();
        assert_eq!(reading.others, ["Sá, Rui (Acme)"]);
    }

    #[test]
    fn without_the_zoom_home_window_my_own_name_only_keeps_my_tile_out_of_the_suggestions() {
        let reading = zoom(&zoom_call(&["Rui Sá", "Ana Lima"], 2, None), "ana").unwrap();
        assert_eq!(reading, Reading { others: names(&["Rui Sá"]), zoom_says_which_one_is_me: false, people: Some(2) });
        let two_anas = zoom(&zoom_call(&["Ana Sá", "Ana Lima"], 2, None), "Ana").unwrap();
        assert_eq!(two_anas.others, ["Ana Sá", "Ana Lima"]);

        let mut roster = Roster::default();
        roster.saw(&reading);
        assert_eq!((roster.names(), roster.only_other()), (names(&["Rui Sá"]).as_slice(), None));
    }

    #[test]
    fn someone_whose_name_starts_like_mine_is_not_taken_for_me() {
        let mut roster = Roster::default();
        roster.saw(&zoom(&zoom_call(&["Ana Sá", "A. Lima"], 2, None), "Ana").unwrap());
        assert_eq!(roster.only_other(), None);
    }

    #[test]
    fn a_reading_that_could_not_tell_me_apart_does_not_spoil_a_later_one_that_can() {
        let mut roster = Roster::default();
        roster.saw(&zoom(&zoom_call(&["Rui Sá", "Ana Lima"], 2, None), "Me").unwrap());
        assert_eq!((roster.names(), roster.only_other()), (names(&["Rui Sá", "Ana Lima"]).as_slice(), None));
        assert!(roster.saw(&zoom(&zoom_call(&["Rui Sá", "Ana Lima"], 2, Some("Ana Lima")), "Me").unwrap()));
        assert_eq!(roster.only_other(), Some("Rui Sá"));
    }

    #[test]
    fn the_other_side_is_named_only_when_zoom_counts_two_people() {
        let mut roster = Roster::default();
        roster.saw(&Reading { others: names(&["Rui Sá"]), zoom_says_which_one_is_me: true, people: None });
        roster.saw(&Reading { others: names(&["Rui Sá"]), zoom_says_which_one_is_me: true, people: Some(1) });
        assert_eq!(roster.only_other(), None);
    }

    #[test]
    fn one_person_shown_on_two_tiles_is_one_person() {
        let reading = zoom(&zoom_call(&["Rui Sá", "Rui Sá", "Ana Lima"], 2, Some("Ana Lima")), "Me").unwrap();
        assert_eq!(reading.others, ["Rui Sá"]);
    }

    #[test]
    fn my_tile_is_the_longest_name_my_zoom_profile_starts_with() {
        let reading = zoom(&zoom_call(&["Lima", "Lima, Ana"], 2, Some("Lima, Ana")), "Me").unwrap();
        assert_eq!(reading.others, ["Lima"]);
    }

    #[test]
    fn a_second_person_taking_the_place_of_the_first_makes_it_a_group() {
        let mut roster = Roster::default();
        roster.saw(&zoom(&zoom_call(&["Rui Sá", "Ana Lima"], 2, Some("Ana Lima")), "Me").unwrap());
        assert!(roster.saw(&zoom(&zoom_call(&["Eva Reis", "Ana Lima"], 2, Some("Ana Lima")), "Me").unwrap()));
        assert_eq!((roster.names(), roster.only_other()), (names(&["Rui Sá", "Eva Reis"]).as_slice(), None));
    }

    #[test]
    fn the_count_is_the_number_in_front_of_the_word_for_participants() {
        assert_eq!(counted("Open participants panel, closed, 1 participants"), Some(1));
        assert_eq!(counted("Close participants panel, open, 12 participants"), Some(12));
        assert_eq!(counted("Abrir painel de participantes, fechado, 2 participantes"), Some(2));
        assert_eq!(counted("Participants"), None);
    }

    #[test]
    fn a_group_meeting_only_suggests_names_even_after_people_leave() {
        let mut roster = Roster::default();
        roster.saw(&zoom(&zoom_call(&["Rui Sá", "Ana Lima"], 3, Some("Ana Lima")), "Me").unwrap());
        assert_eq!(roster.only_other(), None);
        roster.saw(&zoom(&zoom_call(&["Rui Sá", "Eva Reis", "Ana Lima"], 3, Some("Ana Lima")), "Me").unwrap());
        roster.saw(&zoom(&zoom_call(&["Rui Sá", "Ana Lima"], 2, Some("Ana Lima")), "Me").unwrap());
        assert_eq!(roster.names(), ["Rui Sá", "Eva Reis"]);
        assert_eq!(roster.only_other(), None);
    }

    #[test]
    fn zoom_without_a_meeting_window_reads_nothing() {
        assert_eq!(zoom(&from_outline("AXWindow  t=Zoom Workplace\n AXButton  d=Zoom, Ana Lima, Available, Basic account\n"), "Me"), None);
    }
}
