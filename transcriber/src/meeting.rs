use crate::windows::{self, Element};

pub const ZOOM: &str = "us.zoom.xos";
const ZOOM_MEETING_WINDOW: &str = "zm.meeting.window.main";
const ZOOM_PARTICIPANTS_BUTTON: &str = "participant";
const DEPTH_OF_A_MEETING_WINDOW: usize = 5;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Reading {
    pub others: Vec<String>,
    pub i_am_left_out: bool,
    pub people: Option<usize>,
}

pub fn read(my_name: &str) -> Option<Reading> {
    let depth = |window: &Element| if window.identifier == ZOOM_MEETING_WINDOW { DEPTH_OF_A_MEETING_WINDOW } else { 1 };
    zoom(&windows::of_app(ZOOM, depth), my_name)
}

pub fn zoom(windows: &[Element], my_name: &str) -> Option<Reading> {
    let meeting = windows.iter().find(|window| window.identifier == ZOOM_MEETING_WINDOW)?;
    let inside = meeting.all();
    let mut names: Vec<&str> = inside.iter().filter_map(|element| zoom_tile(element)).collect();
    let signed_in_as = |name: &str| {
        let profile = format!("Zoom, {name}, ");
        windows.iter().flat_map(|window| &window.children).any(|element| element.description.starts_with(&profile))
    };
    let me = names.iter().copied().find(|name| signed_in_as(name)).or_else(|| only_one_called(&names, my_name));
    names.retain(|name| Some(*name) != me);
    let people = inside.iter().find(|element| element.identifier == ZOOM_PARTICIPANTS_BUTTON).and_then(|button| counted(&button.description));
    Some(Reading { others: names.into_iter().map(String::from).collect(), i_am_left_out: me.is_some(), people })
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
    let count = description.rsplit(", ").next()?.strip_suffix(" participants")?;
    count.parse().ok()
}

#[derive(Debug, Default)]
pub struct Roster {
    names: Vec<String>,
    seen_as_a_pair: bool,
    seen_as_a_group: bool,
}

impl Roster {
    pub fn saw(&mut self, reading: &Reading) -> bool {
        let before = (self.names.len(), self.only_other().is_some());
        for name in &reading.others {
            if !self.names.contains(name) {
                self.names.push(name.clone());
            }
        }
        self.seen_as_a_group |= reading.others.len() > 1 || reading.people.is_some_and(|people| people > 2);
        self.seen_as_a_pair |= reading.i_am_left_out && reading.others.len() == 1 && reading.people == Some(2);
        before != (self.names.len(), self.only_other().is_some())
    }

    pub fn names(&self) -> &[String] {
        &self.names
    }

    pub fn only_other(&self) -> Option<&str> {
        match self.names.as_slice() {
            [only] if self.seen_as_a_pair && !self.seen_as_a_group => Some(only),
            _ => None,
        }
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
        assert_eq!(reading, Reading { others: Vec::new(), i_am_left_out: true, people: Some(1) });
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
    fn without_the_zoom_home_window_my_own_name_finds_my_tile() {
        let reading = zoom(&zoom_call(&["Rui Sá", "Ana Lima"], 2, None), "ana").unwrap();
        assert_eq!((reading.others, reading.i_am_left_out), (names(&["Rui Sá"]), true));
        let two_anas = zoom(&zoom_call(&["Ana Sá", "Ana Lima"], 2, None), "Ana").unwrap();
        assert_eq!((two_anas.others, two_anas.i_am_left_out), (names(&["Ana Sá", "Ana Lima"]), false));
    }

    #[test]
    fn nobody_is_named_for_sure_when_i_cannot_be_told_from_the_others() {
        let mut roster = Roster::default();
        roster.saw(&zoom(&zoom_call(&["Rui Sá", "Ana Lima"], 2, None), "Me").unwrap());
        assert_eq!(roster.names(), ["Rui Sá", "Ana Lima"]);
        assert_eq!(roster.only_other(), None);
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
