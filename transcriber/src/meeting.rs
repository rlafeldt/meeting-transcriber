use std::time::Instant;

use crate::windows::{self, Element, Identifiers, WebContent};

pub const ZOOM: &str = "us.zoom.xos";
const ZOOM_MEETING_WINDOW: &str = "zm.meeting.window.main";
const ZOOM_PARTICIPANTS_BUTTON: &str = "participant";
const ZOOM_JOINED_ROW: &str = "ZMHCTableItemType_PANELIST";
const ZOOM_ROLES: [&str; 4] = ["Host", "Co-host", "Guest", ZOOM_ME];
const ZOOM_ME: &str = "me";
const DEPTH_OF_A_MEETING_WINDOW: usize = 5;

const SAFARI: &str = "com.apple.Safari";
const CHROME: &str = "com.google.Chrome";
const MEET_BROWSERS: [&str; 2] = [SAFARI, CHROME];
const MEET_WINDOW: &str = "Meet - ";
const MEET_PAGE: &str = "https://meet.google.com/";
const MEET_PARTICIPANTS: &str = "Participants";
const MEET_COUNT: &str = "Contributors ";
const MEET_ME: &str = "(You)";
const DEPTH_OF_A_WEB_PAGE: usize = 40;

pub const TEAMS: &str = "com.microsoft.teams2";
const TEAMS_LEAVE: &str = "hangup-button";
const DEPTH_OF_THE_TEAMS_LEAVE_BUTTON: usize = 18;
const TEAMS_SECTION: &str = "roster-title-section-";
const TEAMS_JOINED: &str = "roster-title-section-2";
const TEAMS_ROW: &str = "calling-roster-item-";
const TEAMS_NAME: &str = "roster-avatar-img-";
const TEAMS_MY_TILE: &str = "Myself video, ";
const TEAMS_PAGE: &str = "https://teams.microsoft.com/";

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Reading {
    pub others: Vec<String>,
    pub the_app_says_which_one_is_me: bool,
    pub people: Option<usize>,
}

#[derive(Debug, Default)]
pub struct Meetings {
    web: WebContent,
    waiting_for_a_page: bool,
}

impl Meetings {
    pub fn read(&mut self, my_name: &str) -> Option<Reading> {
        self.waiting_for_a_page = false;
        let until = windows::deadline();
        zoom_now(my_name, until).or_else(|| MEET_BROWSERS.iter().find_map(|browser| self.meet_in(browser, until))).or_else(|| self.teams_now(until))
    }

    fn teams_now(&mut self, until: Instant) -> Option<Reading> {
        if windows::of_app(TEAMS, Identifiers::OfTheApp, until, |_| 0).windows.len() < 2 {
            self.web.hide(TEAMS);
            return None;
        }
        self.waiting_for_a_page |= self.web.show(TEAMS);
        let in_a_call = |window: &&Element| window.all().iter().any(|element| element.identifier == TEAMS_LEAVE);
        let glance = windows::of_app(TEAMS, Identifiers::AlsoOfItsPages, until, |_| DEPTH_OF_THE_TEAMS_LEAVE_BUTTON);
        let call = glance.windows.iter().find(in_a_call)?.title.clone();
        let read = windows::of_app(TEAMS, Identifiers::AlsoOfItsPages, until, |window| if window.title == call { DEPTH_OF_A_WEB_PAGE } else { 0 });
        if read.cut_short {
            return None;
        }
        teams(&read.windows)
    }

    pub fn is_waiting_for_a_page(&self) -> bool {
        self.waiting_for_a_page
    }

    fn meet_in(&mut self, browser: &str, until: Instant) -> Option<Reading> {
        let shows_meet = |window: &Element| window.title.starts_with(MEET_WINDOW);
        let read = windows::of_app(browser, Identifiers::OfTheApp, until, |window| if shows_meet(window) { DEPTH_OF_A_WEB_PAGE } else { 0 });
        if !read.windows.iter().any(shows_meet) {
            self.web.hide(browser);
            return None;
        }
        if shows_pages_only_when_asked(browser) {
            self.waiting_for_a_page |= self.web.show(browser);
        }
        if read.cut_short {
            return None;
        }
        meet(&read.windows)
    }
}

pub fn shows_pages_only_when_asked(app: &str) -> bool {
    app == CHROME || app == TEAMS
}

fn zoom_now(my_name: &str, until: Instant) -> Option<Reading> {
    let depth = |window: &Element| if window.identifier == ZOOM_MEETING_WINDOW { DEPTH_OF_A_MEETING_WINDOW } else { 1 };
    let read = windows::of_app(ZOOM, Identifiers::OfTheApp, until, depth);
    if read.cut_short {
        return None;
    }
    zoom(&read.windows, my_name)
}

pub fn meet(windows: &[Element]) -> Option<Reading> {
    let on_meet = on_pages_from(MEET_PAGE, windows);
    let list = on_meet.iter().find(|element| element.role == "AXList" && element.title == MEET_PARTICIPANTS)?;
    let listed: Vec<(&str, bool)> = list.children.iter().filter_map(meet_listed).collect();
    let counted = on_meet.iter().find_map(|element| element.title.strip_prefix(MEET_COUNT).filter(|_| element.role == "AXButton")?.parse::<usize>().ok());
    let the_app_says_which_one_is_me = listed.iter().filter(|(_, is_me)| *is_me).count() == 1;
    Some(Reading { others: others_among(&listed), the_app_says_which_one_is_me, people: Some(counted.unwrap_or(0).max(listed.len())) })
}

pub fn teams(windows: &[Element]) -> Option<Reading> {
    let inside = windows.iter().map(|window| on_pages_from(TEAMS_PAGE, std::slice::from_ref(window))).find(|page| page.iter().any(|element| element.identifier == TEAMS_LEAVE))?;
    let mut joined: Vec<&str> = Vec::new();
    let mut counted = None;
    let mut under_joined = false;
    for row in inside.iter().filter(|element| element.role == "AXRow") {
        if let Some(section) = row.children.iter().find(|child| child.identifier.starts_with(TEAMS_SECTION)) {
            under_joined = section.identifier == TEAMS_JOINED;
            if under_joined {
                counted = section.title.rsplit(|c: char| !c.is_ascii_digit()).find(|digits| !digits.is_empty()).and_then(|digits| digits.parse::<usize>().ok());
            }
        } else if under_joined && let Some(name) = row.children.iter().find(|child| child.identifier.starts_with(TEAMS_ROW)).and_then(teams_name) {
            joined.push(name);
        }
    }
    if joined.is_empty() {
        return None;
    }
    let people = counted.unwrap_or(0).max(joined.len());
    let my_tile = inside.iter().find_map(|element| element.title.strip_prefix(TEAMS_MY_TILE).filter(|_| element.role == "AXImage"));
    let on_my_tile = |name: &&str| my_tile.is_some_and(|tile| tile.strip_prefix(*name).is_some_and(|rest| rest.starts_with(", ")));
    let mut on_my_tile: Vec<&str> = joined.iter().copied().filter(on_my_tile).collect();
    on_my_tile.sort_unstable();
    on_my_tile.dedup();
    let me = match on_my_tile.as_slice() {
        [me] => Some(*me),
        [] => joined.first().copied().filter(|_| people == 1),
        _ => None,
    };
    let mine = me.and_then(|me| joined.iter().position(|name| *name == me));
    let listed: Vec<(&str, bool)> = joined.iter().enumerate().map(|(at, name)| (*name, Some(at) == mine)).collect();
    Some(Reading { others: others_among(&listed), the_app_says_which_one_is_me: me.is_some(), people: Some(people) })
}

fn on_pages_from<'a>(site: &str, elements: &'a [Element]) -> Vec<&'a Element> {
    fn collect<'a>(site: &str, elements: &'a [Element], on_a_page: bool, found: &mut Vec<&'a Element>) {
        for element in elements {
            let is_a_page = element.role == windows::WEB_PAGE;
            if is_a_page && !element.url.starts_with(site) {
                continue;
            }
            if on_a_page || is_a_page {
                found.push(element);
            }
            collect(site, &element.children, on_a_page || is_a_page, found);
        }
    }
    let mut found = Vec::new();
    collect(site, elements, false, &mut found);
    found
}

fn teams_name(row: &Element) -> Option<&str> {
    let named = row.children.iter().find(|child| child.identifier.starts_with(TEAMS_NAME))?;
    named.children.iter().find(|child| child.role == "AXStaticText").map(|text| text.value.as_str()).filter(|name| !name.is_empty())
}

fn meet_listed(element: &Element) -> Option<(&str, bool)> {
    if element.role != "AXGroup" || element.title.is_empty() {
        return None;
    }
    let mut shown = element.children.iter().filter(|child| child.role == "AXStaticText").map(|text| text.value.as_str());
    let is_me = shown.next() == Some(element.title.as_str()) && shown.any(|text| text == MEET_ME);
    Some((&element.title, is_me))
}

fn others_among(listed: &[(&str, bool)]) -> Vec<String> {
    let mut others: Vec<String> = Vec::new();
    for (name, _) in listed.iter().filter(|(_, is_me)| !is_me) {
        if !others.iter().any(|other| other == name) {
            others.push(name.to_string());
        }
    }
    others
}

pub fn zoom(windows: &[Element], my_name: &str) -> Option<Reading> {
    let meeting = windows.iter().find(|window| window.identifier == ZOOM_MEETING_WINDOW)?;
    let inside = meeting.all();
    let counted = inside.iter().find(|element| element.identifier == ZOOM_PARTICIPANTS_BUTTON).and_then(|button| counted(&button.description));
    let listed: Vec<(&str, bool)> = inside.iter().filter_map(|element| zoom_listed(element)).collect();
    if !listed.is_empty() {
        let the_app_says_which_one_is_me = listed.iter().any(|(_, is_me)| *is_me);
        return Some(Reading { others: others_among(&listed), the_app_says_which_one_is_me, people: counted.or(Some(listed.len())) });
    }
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
    let signed_in: Vec<&str> = names.iter().copied().filter(signed_in_as).collect();
    let signed_in = match signed_in.as_slice() {
        [name] => Some(*name),
        _ => None,
    };
    let me = signed_in.or_else(|| only_one_called(&names, my_name));
    names.retain(|name| Some(*name) != me);
    Some(Reading { others: names.into_iter().map(String::from).collect(), the_app_says_which_one_is_me: signed_in.is_some(), people: counted })
}

fn zoom_listed(element: &Element) -> Option<(&str, bool)> {
    if element.identifier != ZOOM_JOINED_ROW {
        return None;
    }
    let shown = element.children.iter().find(|child| child.role == "AXStaticText").map(|text| text.value.as_str())?;
    let with_roles = shown.strip_suffix(')').and_then(|shown| shown.rsplit_once(" ("));
    let roles = |listed: &str| listed.split(", ").map(str::to_owned).collect::<Vec<_>>();
    match with_roles.map(|(name, listed)| (name, roles(listed))) {
        Some((name, roles)) if roles.iter().all(|role| ZOOM_ROLES.contains(&role.as_str())) => Some((name, roles.iter().any(|role| role == ZOOM_ME))),
        _ => Some((shown, false)),
    }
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
        let others_for_sure = reading.the_app_says_which_one_is_me.then_some(reading.others.as_slice());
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
            outline += &format!(" AXTabGroup  d={name}, Computer audio unmuted, Video off\n  AXImage  \n  AXButton  d={name}\n");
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

    fn zoom_call_with_the_list_open(tiles: &[&str], waiting: &[&str], joined: &[&str]) -> Vec<Element> {
        let mut outline = String::from("AXWindow  t=Zoom Meeting | id=zm.meeting.window.main\n");
        for name in tiles {
            outline += &format!(" AXTabGroup  d={name}, Computer audio muted, Video off\n  AXImage  \n  AXButton  d={name}\n");
        }
        outline += " AXScrollArea  \n  AXOutline  d=Participants list\n";
        if !waiting.is_empty() {
            outline += &format!("   AXRow  \n    AXCell  id=ZMHCTableItemType_WAITINGLIST_Group\n     AXStaticText  v=Waiting room ({})\n     AXButton  d=Message\n", waiting.len());
            for name in waiting {
                outline += &format!("   AXRow  \n    AXCell  d={name} selected, press space to admit | id=ZMHCTableItemType_WAITINGLIST\n     AXStaticText  v={name}\n     AXButton  d=Admit\n     AXButton  d=Remove\n");
            }
            outline += &format!("   AXRow  \n    AXCell  id=ZMHCTableItemType_PANELIST_Group\n     AXStaticText  v=Joined ({})\n     AXImage  \n", joined.len());
        }
        for shown in joined {
            outline += &format!("   AXRow  \n    AXCell  id=ZMHCTableItemType_PANELIST\n     AXStaticText  v={shown}\n     AXMenuButton  d=More options, collapsed\n     AXButton  d=Mute\n");
        }
        outline += &format!(" AXButton  d=Invite\n AXButton  d=Mute all\n AXUnknown  d=Participants ({})\n  AXButton  t=Close | d=Button\n", joined.len());
        outline += "AXWindow  t=Zoom Workplace\n AXButton  d=Zoom, Ana Lima, In a Zoom Meeting, Basic account\n";
        from_outline(&outline)
    }

    #[test]
    fn the_open_participants_list_says_who_joined_and_which_one_is_me() {
        let reading = zoom(&zoom_call_with_the_list_open(&["Rui Sá", "Ana Lima"], &[], &["Ana Lima (Host, me)", "Rui Sá"]), "Me").unwrap();
        assert_eq!(reading, Reading { others: names(&["Rui Sá"]), the_app_says_which_one_is_me: true, people: Some(2) });
        let mut roster = Roster::default();
        roster.saw(&reading);
        assert_eq!(roster.only_other(), Some("Rui Sá"));
    }

    #[test]
    fn someone_in_the_waiting_room_has_not_joined() {
        let reading = zoom(&zoom_call_with_the_list_open(&["Ana Lima"], &["Rui Sá"], &["Ana Lima (Host, me)"]), "Me").unwrap();
        assert_eq!(reading, Reading { others: Vec::new(), the_app_says_which_one_is_me: true, people: Some(1) });
    }

    #[test]
    fn roles_are_not_part_of_a_name_but_other_brackets_are() {
        let joined = ["Ana Lima (me)", "Rui Sá (Co-host)", "Eva Reis (Acme)", "Ivo Paz (Guest)"];
        let reading = zoom(&zoom_call_with_the_list_open(&[], &[], &joined), "Me").unwrap();
        assert_eq!(reading, Reading { others: names(&["Rui Sá", "Eva Reis (Acme)", "Ivo Paz"]), the_app_says_which_one_is_me: true, people: Some(4) });
    }

    fn names(others: &[&str]) -> Vec<String> {
        others.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn alone_in_a_zoom_meeting_there_is_nobody_to_name() {
        let reading = zoom(&zoom_call(&["Ana Lima"], 1, Some("Ana Lima")), "Me").unwrap();
        assert_eq!(reading, Reading { others: Vec::new(), the_app_says_which_one_is_me: true, people: Some(1) });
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
        assert_eq!(reading, Reading { others: names(&["Rui Sá"]), the_app_says_which_one_is_me: false, people: Some(2) });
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
        roster.saw(&Reading { others: names(&["Rui Sá"]), the_app_says_which_one_is_me: true, people: None });
        roster.saw(&Reading { others: names(&["Rui Sá"]), the_app_says_which_one_is_me: true, people: Some(1) });
        assert_eq!(roster.only_other(), None);
    }

    #[test]
    fn one_person_shown_on_two_tiles_is_one_person() {
        let reading = zoom(&zoom_call(&["Rui Sá", "Rui Sá", "Ana Lima"], 2, Some("Ana Lima")), "Me").unwrap();
        assert_eq!(reading.others, ["Rui Sá"]);
    }

    #[test]
    fn two_tiles_my_zoom_profile_could_start_with_leave_open_which_one_is_me() {
        let reading = zoom(&zoom_call(&["Lima", "Lima, Ana"], 2, Some("Lima, Ana")), "Me").unwrap();
        assert_eq!(reading, Reading { others: names(&["Lima", "Lima, Ana"]), the_app_says_which_one_is_me: false, people: Some(2) });
        let posing = zoom(&zoom_call(&["Ana Lima, In a Zoom Meeting", "Ana Lima"], 2, Some("Ana Lima")), "Me").unwrap();
        assert!(!posing.the_app_says_which_one_is_me);
    }

    #[test]
    fn a_page_shown_inside_a_call_cannot_pose_as_its_list_of_people() {
        let inside = "   AXGroup  \n    AXWebArea  t=App | u=https://example.org/app\n     AXButton  t=Leave | id=hangup-button\n";
        let fake_teams = inside.to_string()
            + "     AXImage  t=Myself video, Lima, Ana, Muted\n     AXRow  t=In this meeting, 2 total\n      AXGroup  id=roster-title-section-2\n"
            + "     AXRow  \n      AXGroup  id=calling-roster-item-1\n       AXGroup  id=roster-avatar-img-1\n        AXStaticText  v=Lima, Ana\n"
            + "     AXRow  \n      AXGroup  id=calling-roster-item-2\n       AXGroup  id=roster-avatar-img-2\n        AXStaticText  v=Eva Reis\n";
        let teams_window = String::from("AXWindow  t=Weekly | Acme\n AXWebArea  t=Weekly | Acme | u=https://teams.microsoft.com/v2/\n  AXButton  t=Leave | id=hangup-button\n  AXImage  t=Myself video, Lima, Ana, Muted\n") + &fake_teams;
        assert_eq!(teams(&from_outline(&teams_window)), None);
        assert_eq!(teams(&from_outline(&teams_window.replace("https://teams.microsoft.com/v2/", "https://example.org/"))), None);

        let fake_meet = "   AXGroup  \n    AXWebArea  t=App | u=https://example.org/app\n     AXButton  t=Contributors 2\n     AXList  t=Participants\n      AXGroup  t=Ana Lima\n       AXStaticText  v=Ana Lima\n       AXStaticText  v=(You)\n      AXGroup  t=Eva Reis\n       AXStaticText  v=Eva Reis\n";
        let meet_window = format!("AXWindow  t=Meet - abc-defg-hij\n AXWebArea  t=Meet - abc-defg-hij | u={MEET}\n  AXButton  t=Leave call\n{fake_meet}");
        assert_eq!(meet(&from_outline(&meet_window)), None);
    }

    #[test]
    fn a_teams_guest_named_like_the_start_of_my_tile_leaves_open_which_one_is_me() {
        let reading = teams(&teams_call(Some("Lima, Ana"), &[(JOINED, "In this meeting, 2 total", &["Lima, Ana", "Lima, Ana, Muted"])])).unwrap();
        assert_eq!(reading, Reading { others: names(&["Lima, Ana", "Lima, Ana, Muted"]), the_app_says_which_one_is_me: false, people: Some(2) });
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

    fn meet_call(page: &str, contributors: Option<usize>, listed: &[(&str, &[&str])]) -> Vec<Element> {
        let mut outline = format!("AXWindow  t=Meet - abc-defg-hij - Google Chrome\n AXGroup  \n  AXWebArea  t=Meet - abc-defg-hij | u={page}\n");
        outline += "   AXGroup  t=Side panel | d=Side panel\n    AXHeading  t=People | d=People\n";
        if let Some(contributors) = contributors {
            outline += &format!("    AXButton  t=Contributors {contributors}\n");
        }
        outline += "    AXGroup  t=In call | d=In call\n     AXList  t=Participants | d=Participants\n";
        for (name, shown) in listed {
            outline += &format!("      AXGroup  t={name} | d={name}\n       AXGroup  \n");
            for text in *shown {
                outline += &format!("       AXStaticText  v={text}\n");
            }
            outline += "       AXGroup  \n        AXStaticText  v=Meeting host\n";
        }
        outline += "   AXButton  t=Leave call | d=Leave call\n";
        from_outline(&outline)
    }

    const MEET: &str = "https://meet.google.com/abc-defg-hij";

    #[test]
    fn the_people_panel_of_a_meet_call_says_who_is_there_and_which_one_is_me() {
        let reading = meet(&meet_call(MEET, Some(2), &[("Ana Lima", &["Ana Lima", "(You)"]), ("Rui Sá", &["Rui Sá"])])).unwrap();
        assert_eq!(reading, Reading { others: names(&["Rui Sá"]), the_app_says_which_one_is_me: true, people: Some(2) });
        let mut roster = Roster::default();
        roster.saw(&reading);
        assert_eq!(roster.only_other(), Some("Rui Sá"));
    }

    #[test]
    fn alone_in_a_meet_call_there_is_nobody_to_name() {
        let reading = meet(&meet_call(MEET, Some(1), &[("Ana Lima", &["Ana Lima", "(You)"])])).unwrap();
        assert_eq!(reading, Reading { others: Vec::new(), the_app_says_which_one_is_me: true, people: Some(1) });
    }

    #[test]
    fn a_guest_who_calls_themselves_you_is_not_taken_for_me() {
        let reading = meet(&meet_call(MEET, Some(2), &[("Ana Lima", &["Ana Lima"]), ("(You)", &["(You)"])])).unwrap();
        assert_eq!(reading, Reading { others: names(&["Ana Lima", "(You)"]), the_app_says_which_one_is_me: false, people: Some(2) });
        let two_marked = meet(&meet_call(MEET, Some(2), &[("Ana Lima", &["Ana Lima", "(You)"]), ("Rui Sá", &["Rui Sá", "(You)"])])).unwrap();
        assert!(!two_marked.the_app_says_which_one_is_me);
    }

    #[test]
    fn more_contributors_than_the_list_shows_is_a_group() {
        let reading = meet(&meet_call(MEET, Some(3), &[("Ana Lima", &["Ana Lima", "(You)"]), ("Rui Sá", &["Rui Sá"])])).unwrap();
        assert_eq!(reading.people, Some(3));
        let uncounted = meet(&meet_call(MEET, None, &[("Ana Lima", &["Ana Lima", "(You)"]), ("Rui Sá", &["Rui Sá"])])).unwrap();
        assert_eq!(uncounted.people, Some(2));
    }

    #[test]
    fn a_page_that_only_looks_like_meet_is_not_read() {
        let listed: &[(&str, &[&str])] = &[("Ana Lima", &["Ana Lima", "(You)"]), ("Rui Sá", &["Rui Sá"])];
        assert_eq!(meet(&meet_call("https://meet.google.com.example.org/abc", Some(2), listed)), None);
        assert_eq!(meet(&meet_call("", Some(2), listed)), None);
    }

    #[test]
    fn a_meet_call_with_the_people_panel_closed_reads_nothing() {
        let outline = format!("AXWindow  t=Meet - abc-defg-hij - Google Chrome\n AXWebArea  t=Meet - abc-defg-hij | u={MEET}\n  AXStaticText  v=Ana Lima\n  AXButton  t=Leave call\n");
        assert_eq!(meet(&from_outline(&outline)), None);
    }

    fn teams_call(my_tile: Option<&str>, sections: &[(&str, &str, &[&str])]) -> Vec<Element> {
        let mut outline = String::from("AXWindow  t=Weekly | Acme\n AXWebArea  t=Weekly | Acme | u=https://teams.microsoft.com/v2/\n  AXButton  t=Leave | id=hangup-button\n");
        if let Some(name) = my_tile {
            outline += &format!("  AXImage  t=Myself video, {name}, Muted, Has context menu\n");
        }
        outline += "  AXMenuItem  t=Rui Sá, muted, Context menu is available\n   AXStaticText  v=Rui Sá\n";
        if !sections.is_empty() {
            outline += "  AXOutline  t=Attendees\n";
        }
        for (section, title, names) in sections {
            outline += &format!("   AXRow  t={title}\n    AXGroup  t={title} | id={section}\n     AXStaticText  v={title}\n");
            for name in *names {
                outline += &format!("   AXRow  t={name}, Muted | id=menu1\n    AXGroup  t={name}, Muted | id=calling-roster-item-8:orgid:1\n     AXGroup  id=roster-avatar-img-8:orgid:1\n      AXStaticText  v={name}\n     AXImage  t=Muted | id=roster-mic-button-8:orgid:1\n");
            }
        }
        outline += "AXWindow  t=Calendar | Acme\n AXWebArea  t=Calendar | Acme | u=https://teams.microsoft.com/v2/\n  AXButton  t=Teams\n";
        from_outline(&outline)
    }

    const JOINED: &str = "roster-title-section-2";

    #[test]
    fn the_participants_pane_of_a_teams_call_says_who_joined_and_my_own_tile_says_which_one_is_me() {
        let reading = teams(&teams_call(Some("Lima, Ana"), &[(JOINED, "In this meeting, 2 total", &["Lima, Ana", "Rui Sá"])])).unwrap();
        assert_eq!(reading, Reading { others: names(&["Rui Sá"]), the_app_says_which_one_is_me: true, people: Some(2) });
        let mut roster = Roster::default();
        roster.saw(&reading);
        assert_eq!(roster.only_other(), Some("Rui Sá"));
    }

    #[test]
    fn someone_in_the_teams_lobby_has_not_joined() {
        let sections: &[(&str, &str, &[&str])] = &[("roster-title-section-1", "Waiting in lobby, 1 total", &["Rui Sá"]), (JOINED, "In this meeting, 1 total", &["Lima, Ana"])];
        let reading = teams(&teams_call(None, sections)).unwrap();
        assert_eq!(reading, Reading { others: Vec::new(), the_app_says_which_one_is_me: true, people: Some(1) });
    }

    #[test]
    fn without_my_own_tile_teams_does_not_say_which_one_is_me() {
        let reading = teams(&teams_call(None, &[(JOINED, "In this meeting, 2 total", &["Lima, Ana", "Rui Sá"])])).unwrap();
        assert_eq!(reading, Reading { others: names(&["Lima, Ana", "Rui Sá"]), the_app_says_which_one_is_me: false, people: Some(2) });
    }

    #[test]
    fn someone_with_my_name_in_a_teams_call_is_still_the_other_side() {
        let reading = teams(&teams_call(Some("Lima, Ana"), &[(JOINED, "In this meeting, 2 total", &["Lima, Ana", "Lima, Ana"])])).unwrap();
        assert_eq!(reading, Reading { others: names(&["Lima, Ana"]), the_app_says_which_one_is_me: true, people: Some(2) });
    }

    #[test]
    fn a_teams_list_that_shows_fewer_people_than_it_counts_is_a_group() {
        let reading = teams(&teams_call(Some("Lima, Ana"), &[(JOINED, "In this meeting, 14 total", &["Lima, Ana", "Rui Sá"])])).unwrap();
        assert_eq!(reading.people, Some(14));
    }

    #[test]
    fn a_teams_call_with_the_participants_pane_closed_reads_nothing() {
        assert_eq!(teams(&teams_call(Some("Lima, Ana"), &[])), None);
        assert_eq!(teams(&from_outline("AXWindow  t=Calendar | Acme\n AXWebArea  t=Calendar | Acme\n  AXButton  t=Teams\n")), None);
    }

    #[test]
    fn zoom_without_a_meeting_window_reads_nothing() {
        assert_eq!(zoom(&from_outline("AXWindow  t=Zoom Workplace\n AXButton  d=Zoom, Ana Lima, Available, Basic account\n"), "Me"), None);
    }
}
