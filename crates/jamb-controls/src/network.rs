//! The rows of the panel for the network, and its password field.

use std::collections::HashSet;
use std::{fmt, iter, mem, thread};

use iced::Task;
use iced::widget::operation::{self, AbsoluteOffset};
use jamb_control::Command;
use jamb_status::join::{self, Failure};
use jamb_status::networks::{Cable, Link, Networks, Point, Security, Tunnel, Wifi};
use jamb_status::reason;
use jamb_widgets::{Icon, Skeleton, status};

use crate::row::{self, Row, Shape, Target};
use crate::{Controls, Message, view};

/// The number of networks that the panel expects from a search.
const EXPECTED: usize = 3;

/// The field for the password of a network, below its row.
#[derive(Clone, Default)]
pub struct Field {
    /// The number of the network.
    pub id: u64,
    pub password: String,
    pub is_shown: bool,
    /// The reason why the last password did not work.
    pub problem: Option<String>,
    /// The connection starts with the password, so the field is not visible.
    pub waits: bool,
}

impl fmt::Debug for Field {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // A password must not be in a report.
        f.debug_struct("Field").field("id", &self.id).finish_non_exhaustive()
    }
}

/// The change after a click on a row.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Run(Change),
    /// The network needs a password first.
    Ask(u64),
    Refuse(&'static str),
    Browse(String),
    Nothing,
}

/// A change of the network, which can take a minute.
#[derive(Clone, PartialEq, Eq)]
pub enum Change {
    Switch(bool),
    End(Link),
    Cable(Cable),
    Tunnel(Tunnel),
    Wifi(Box<Point>, Option<String>),
    /// The dialog for the account of a network.
    Account(Box<Point>),
    /// The removal of a saved network.
    Remove(Box<Point>),
}

impl fmt::Debug for Change {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name())
    }
}

impl Change {
    /// Returns the name of the connection, or that of the whole network.
    fn name(&self) -> String {
        match self {
            Self::Switch(_) => "Wi-Fi".into(),
            Self::End(_) => "The connection".into(),
            Self::Cable(_) => "The cable".into(),
            Self::Tunnel(tunnel) => tunnel.name.clone(),
            Self::Wifi(point, _) | Self::Account(point) | Self::Remove(point) => point.name.clone(),
        }
    }

    /// Makes the change and waits for its result.
    pub fn apply(self) -> Outcome {
        let network = if let Self::Wifi(point, _) = &self { Some(point.id) } else { None };
        let name = self.name();
        let failure = |error: zbus::Error| Failure { needs_password: false, text: reason(&error) };
        let result = match &self {
            Self::Switch(is_on) => join::switch(*is_on).map_err(failure),
            Self::End(Link::Starts(active) | Link::On(active)) => {
                join::disconnect(active).map_err(failure)
            }
            Self::End(Link::Off) => Ok(()),
            Self::Cable(cable) => join::connect_cable(cable),
            Self::Tunnel(tunnel) => join::connect_tunnel(tunnel),
            Self::Wifi(point, password) => join::connect_wifi(point, password.as_deref()),
            Self::Account(point) => join::ask_account(point),
            Self::Remove(point) => {
                point.profile.as_ref().map_or(Ok(()), join::remove).map_err(failure)
            }
        };
        Outcome { name, network, failure: result.err() }
    }
}

/// The result of a change.
#[derive(Clone, Debug)]
pub struct Outcome {
    /// The name of the connection.
    pub name: String,
    /// The number of the Wi-Fi network.
    pub network: Option<u64>,
    pub failure: Option<Failure>,
}

/// The state of the search for networks.
#[derive(Debug, Default)]
pub struct Search {
    /// The networks that were here since the panel opened, but are not in range now.
    pub gone: HashSet<u64>,
    /// The search has found no network at all.
    pub is_over: bool,
}

/// Keeps the networks at the places that they already have in the panel.
pub fn keep_places(old: Option<&Networks>, new: &mut Networks) -> HashSet<u64> {
    let old = old.and_then(|networks| networks.wifi.as_ref());
    let (Some(old), Some(wifi)) = (old, &mut new.wifi) else {
        return HashSet::new();
    };
    let is_on = wifi.is_on && !wifi.is_blocked;
    let leave = |point: &Point| is_on.then(|| Point { link: Link::Off, ..point.clone() });
    let points = mem::take(&mut wifi.points);
    let (points, gone) = row::keep_places(&old.points, points, |point| point.id, leave);
    wifi.points = points;
    gone
}

/// Returns true while a search is the only reason for an empty list.
pub fn is_empty(networks: &Networks) -> bool {
    let wifi = networks.wifi.as_ref();
    wifi.is_some_and(|wifi| wifi.is_on && !wifi.is_blocked && wifi.points.is_empty())
}

/// Returns the connection that needs a login in the browser.
fn login(networks: &Networks) -> Option<Target> {
    networks.page.as_ref()?;
    let is_on = |link: &Link| matches!(link, Link::On(_));
    let cable = networks.cables.iter().find(|cable| is_on(&cable.link));
    let mut points = networks.wifi.iter().flat_map(|wifi| &wifi.points);
    cable
        .map(|cable| Target::Cable(cable.id))
        .or_else(|| points.find(|it| is_on(&it.link)).map(|point| Target::Point(point.id)))
}

pub fn rows(networks: &Networks, field: Option<&Field>, search: &Search) -> Vec<Row> {
    let login = login(networks);
    let mut groups: Vec<Vec<Row>> = Vec::new();
    let is_alone = networks.cables.len() == 1;
    groups.push(
        networks
            .cables
            .iter()
            .map(|cable| {
                let name =
                    if is_alone { "Cable".into() } else { format!("Cable at {}", cable.name) };
                place(Icon::EthernetPort, name, &cable.link, "", Target::Cable(cable.id), login)
            })
            .collect(),
    );
    if !networks.tunnels.is_empty() {
        let tunnels = networks.tunnels.iter().map(|tunnel| {
            let target = Target::Tunnel(tunnel.id);
            place(Icon::Shield, tunnel.name.clone(), &tunnel.link, "", target, login)
        });
        groups.push(iter::once(Shape::Heading("VPN").alone()).chain(tunnels).collect());
    }
    groups.extend(networks.wifi.as_ref().map(|wifi| wifi_rows(wifi, field, search, login)));
    let rows = Row::groups(groups);
    if rows.is_empty() { vec![Shape::Nothing("No network device").alone()] } else { rows }
}

fn wifi_rows(
    wifi: &Wifi,
    field: Option<&Field>,
    search: &Search,
    login: Option<Target>,
) -> Vec<Row> {
    let is_on = wifi.is_on && !wifi.is_blocked;
    let detail = if wifi.is_blocked { "hardware switch is off" } else { "" };
    let switch = Shape::Switch { name: "Wi-Fi", detail: detail.into(), on: is_on };
    let mut rows = vec![switch.with(Target::Wifi)];
    if !is_on {
        return rows;
    }
    if wifi.points.is_empty() && search.is_over {
        rows.push(Shape::Nothing("No networks").alone());
    } else if wifi.points.is_empty() {
        rows.extend(vec![Shape::Skeleton(Skeleton::Place).alone(); EXPECTED]);
    }
    for point in &wifi.points {
        let is_gone = search.gone.contains(&point.id);
        let field = field.filter(|field| field.id == point.id && !field.waits);
        let exception = match point.security {
            _ if is_gone => "out of range",
            _ if let Some(problem) = field.and_then(|field| field.problem.as_deref()) => problem,
            Security::Open => "open",
            Security::Old => "not supported",
            _ => "",
        };
        let icon = status::strength(point.strength);
        let target = Target::Point(point.id);
        let place = place(icon, point.name.clone(), &point.link, exception, target, login);
        rows.push(if is_gone { place.shape.alone() } else { place });
        rows.extend(field.map(|_| Shape::Field.alone()));
    }
    rows
}

/// Returns the row of a connection. Its detail is only for an exception.
fn place(
    icon: Icon,
    name: String,
    link: &Link,
    exception: &str,
    target: Target,
    login: Option<Target>,
) -> Row {
    let detail = match link {
        Link::Starts(_) => "connecting",
        Link::On(_) if login == Some(target) => "login needed",
        _ => exception,
    };
    Shape::Place { icon, name, detail: detail.into(), chosen: matches!(link, Link::On(_)) }
        .with(target)
}

/// Returns the change after a click on a row.
pub fn step(networks: &Networks, target: Target) -> Step {
    let links = |link: &Link, change: Change| match link {
        Link::Off => Step::Run(change),
        link => Step::Run(Change::End(link.clone())),
    };
    if let Some(page) = networks.page.as_ref().filter(|_| login(networks) == Some(target)) {
        return Step::Browse(page.clone());
    }
    match target {
        Target::Wifi => match &networks.wifi {
            // Only the switch of the computer can turn it on.
            Some(wifi) if !wifi.is_blocked => Step::Run(Change::Switch(!wifi.is_on)),
            _ => Step::Nothing,
        },
        Target::Cable(id) => networks
            .cables
            .iter()
            .find(|cable| cable.id == id)
            .map_or(Step::Nothing, |cable| links(&cable.link, Change::Cable(cable.clone()))),
        Target::Tunnel(id) => networks
            .tunnels
            .iter()
            .find(|tunnel| tunnel.id == id)
            .map_or(Step::Nothing, |tunnel| links(&tunnel.link, Change::Tunnel(tunnel.clone()))),
        Target::Point(id) => {
            let Some(point) = point(networks, id) else {
                return Step::Nothing;
            };
            let join = links(&point.link, Change::Wifi(Box::new(point.clone()), None));
            if point.link != Link::Off || point.profile.is_some() {
                return join;
            }
            match point.security {
                Security::Open | Security::Encrypted => join,
                Security::Password | Security::NewPassword => Step::Ask(id),
                Security::Account => Step::Run(Change::Account(Box::new(point.clone()))),
                Security::Certificate => {
                    Step::Refuse("This network needs the installer of your institution.")
                }
                Security::Old => {
                    Step::Refuse("Fedora does not support WEP, because it is not safe.")
                }
            }
        }
        _ => Step::Nothing,
    }
}

pub fn point(networks: &Networks, id: u64) -> Option<&Point> {
    networks.wifi.as_ref()?.points.iter().find(|point| point.id == id)
}

/// Returns the reason why a password cannot be right.
pub fn problem(security: Security, password: &str) -> Option<&'static str> {
    let is_key = password.len() == 64 && password.bytes().all(|byte| byte.is_ascii_hexdigit());
    match security {
        Security::Password if password.len() < 8 => Some("at least 8 characters"),
        Security::Password if !is_key && password.len() > 63 => Some("at most 63 characters"),
        _ if password.is_empty() => Some("no password"),
        _ => None,
    }
}

impl Controls {
    pub fn has_open_field(&self) -> bool {
        self.field.as_ref().is_some_and(|field| !field.waits)
    }

    pub fn run_network(&mut self, target: Target) -> Task<Message> {
        let Some(networks) = &self.networks else {
            return Task::none();
        };
        let next = step(networks, target);
        let open = self.field.take_if(|field| !field.waits);
        match next {
            Step::Run(change) => self.change_network(change),
            // Another click on the same row closes the field.
            Step::Ask(id) if open.is_some_and(|field| field.id == id) => {}
            Step::Ask(id) => return self.ask(Field { id, ..Field::default() }),
            Step::Refuse(reason) => self.error = Some(reason.into()),
            Step::Browse(page) => {
                let program = vec!["xdg-open".into(), page];
                let (app, name) = ("network-login".into(), "the login page".into());
                return self.send(&Command::Start { app, name, program });
            }
            Step::Nothing => {}
        }
        Task::none()
    }

    /// Opens the password field, and moves it into the visible part.
    fn ask(&mut self, field: Field) -> Task<Message> {
        self.field = Some(field);
        self.read_rows();
        self.offset = row::reveal_field(&self.rows, self.offset);
        let offset = AbsoluteOffset { x: 0.0, y: self.offset };
        Task::batch([operation::focus(view::FIELD), operation::scroll_to(view::ROWS, offset)])
    }

    /// Runs a change in a thread of its own, because it can take a minute and the user can end it before.
    pub fn change_network(&self, change: Change) {
        let reports = self.reports.clone();
        thread::spawn(move || {
            let _ = reports.unbounded_send(Message::Outcome(change.apply()));
        });
    }

    /// Connects with the password in the field.
    pub fn join(&mut self) {
        self.error = None;
        let (Some(networks), Some(field)) = (&self.networks, &mut self.field) else {
            return;
        };
        let Some(point) = point(networks, field.id) else {
            self.error = Some("The network is out of range".into());
            return;
        };
        field.problem = problem(point.security, &field.password).map(Into::into);
        if field.problem.is_none() {
            field.waits = true;
            let change = Change::Wifi(Box::new(point.clone()), Some(field.password.clone()));
            self.change_network(change);
        }
    }

    pub fn end_change(&mut self, outcome: Outcome) -> Task<Message> {
        let waiting = self.field.take_if(|field| field.waits && Some(field.id) == outcome.network);
        let Some(failure) = outcome.failure else {
            return Task::none();
        };
        let network = outcome.network.zip(self.networks.as_ref());
        let point = network.and_then(|(id, networks)| point(networks, id));
        match outcome.network {
            Some(_)
                if failure.needs_password
                    && let Some(point) = point.filter(|it| it.security == Security::Account) =>
            {
                self.change_network(Change::Account(Box::new(point.clone())));
                Task::none()
            }
            // A field of another network is open.
            Some(id) if failure.needs_password && self.field.is_none() => {
                let field = waiting.unwrap_or_default();
                self.ask(Field { id, problem: Some(failure.text), waits: false, ..field })
            }
            _ => {
                self.error = Some(format!("{}: {}", outcome.name, failure.text));
                Task::none()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(name: &str, security: Security) -> Point {
        Point {
            id: name.bytes().map(u64::from).sum(),
            name: name.into(),
            ssid: name.into(),
            strength: 80,
            security,
            link: Link::Off,
            profile: None,
            device: "/device".try_into().unwrap(),
            path: "/point".try_into().unwrap(),
        }
    }

    fn networks(points: Vec<Point>) -> Networks {
        let wifi = Wifi { is_on: true, is_blocked: false, points };
        Networks { wifi: Some(wifi), ..Networks::default() }
    }

    #[test]
    fn a_click_asks_only_for_a_password_that_is_not_saved() {
        let active = Link::Starts("/active".try_into().unwrap());
        let cases = [
            (Security::Open, false, "Run"),
            (Security::Encrypted, false, "Run"),
            (Security::Password, false, "Ask"),
            (Security::NewPassword, false, "Ask"),
            (Security::Password, true, "Run"),
            (Security::Account, true, "Run"),
            (Security::Account, false, "Run"),
            (Security::Certificate, true, "Run"),
            (Security::Certificate, false, "Refuse"),
            (Security::Old, false, "Refuse"),
        ];
        for (security, is_saved, expected) in cases {
            let mut point = point("a", security);
            point.profile = is_saved.then(|| "/profile".try_into().unwrap());
            let id = point.id;
            let step_of = |point| step(&networks(vec![point]), Target::Point(id));
            let found = format!("{:?}", step_of(point.clone()));
            assert!(found.starts_with(expected), "{security:?} {is_saved} {found}");
            // Another click ends the connection.
            point.link = active.clone();
            assert_eq!(step_of(point), Step::Run(Change::End(active.clone())));
        }
    }

    #[test]
    fn a_new_network_with_an_account_opens_the_dialog() {
        let point = point("a", Security::Account);
        let step = step(&networks(vec![point.clone()]), Target::Point(point.id));
        assert_eq!(step, Step::Run(Change::Account(Box::new(point))));
    }

    #[test]
    fn the_field_is_below_its_network() {
        let networks = networks(vec![
            point("a", Security::Password),
            point("b", Security::Password),
            point("c", Security::Open),
        ]);
        let mut field = Field { id: 98, ..Field::default() };
        let rows = |field: &Field| rows(&networks, Some(field), &Search::default());
        let before = rows(&field);
        let index = before.iter().position(|row| matches!(row.shape, Shape::Field)).unwrap();
        assert_eq!(before[index - 1].target, Some(Target::Point(98)));
        assert_eq!(before[index + 1].target, Some(Target::Point(99)));

        // The reason is in the row of the network, so that no row moves.
        field.problem = Some("wrong password".into());
        let after = rows(&field);
        assert_eq!(detail(&after[index - 1]), "wrong password");
        assert_eq!(format!("{:?}", &after[index..]), format!("{:?}", &before[index..]));
    }

    fn detail(row: &Row) -> &str {
        match &row.shape {
            Shape::Place { detail, .. } | Shape::Switch { detail, .. } => detail,
            _ => "",
        }
    }

    #[test]
    fn only_an_exception_has_a_mark() {
        let on = Link::On("/active".try_into().unwrap());
        let mut networks = networks(vec![
            Point { link: on.clone(), ..point("a", Security::Password) },
            point("b", Security::Password),
            point("c", Security::Account),
            point("d", Security::Encrypted),
        ]);
        let device = "/device".try_into().unwrap();
        networks.cables = vec![Cable { id: 1, name: "a".into(), link: Link::Off, device }];
        let none = Search::default();
        assert_eq!(rows(&networks, None, &none).iter().map(detail).collect::<String>(), "");

        // The connection with the login page opens it.
        networks.page = Some("http://login".into());
        let found = rows(&networks, None, &none);
        let marked: Vec<&Row> = found.iter().filter(|row| !detail(row).is_empty()).collect();
        assert_eq!((marked.len(), detail(marked[0])), (1, "login needed"));
        let target = marked[0].target.unwrap();
        assert_eq!(
            (target, step(&networks, target)),
            (Target::Point(97), Step::Browse("http://login".into()))
        );
        networks.cables[0].link = on;
        assert_eq!(step(&networks, Target::Cable(1)), Step::Browse("http://login".into()));

        let wifi = networks.wifi.as_mut().unwrap();
        wifi.points = vec![point("e", Security::Open), point("f", Security::Old)];
        let details = |networks: &Networks| -> Vec<String> {
            let rows = rows(networks, None, &none);
            rows.iter().skip(2).map(|row| detail(row).to_owned()).collect()
        };
        assert_eq!(details(&networks), ["", "open", "not supported"]);
        networks.wifi.as_mut().unwrap().is_blocked = true;
        assert_eq!(details(&networks), ["hardware switch is off"]);
    }

    #[test]
    fn a_network_out_of_range_keeps_its_place() {
        let on = Link::On("/active".try_into().unwrap());
        let old = networks(vec![
            Point { link: on, ..point("a", Security::Open) },
            point("b", Security::Open),
        ]);
        let mut new = networks(vec![point("c", Security::Open), point("b", Security::Open)]);
        let gone = keep_places(Some(&old), &mut new);
        let search = Search { gone, is_over: false };
        let found = rows(&new, None, &search);
        let targets: Vec<Option<Target>> = found[1..].iter().map(|row| row.target).collect();
        assert_eq!(targets, [None, Some(Target::Point(98)), Some(Target::Point(99))]);
        assert_eq!(detail(&found[1]), "out of range");

        // It is here again.
        let mut again = networks(vec![point("a", Security::Open)]);
        let gone = keep_places(Some(&new), &mut again);
        assert_eq!(gone, HashSet::from([98, 99]));

        let mut off = networks(Vec::new());
        off.wifi.as_mut().unwrap().is_on = false;
        assert_eq!(keep_places(Some(&again), &mut off), HashSet::new());
        assert_eq!(rows(&off, None, &Search::default()).len(), 1);
    }

    #[test]
    fn a_search_shows_shapes_until_it_ends() {
        let networks = networks(Vec::new());
        assert!(is_empty(&networks));
        let mut search = Search::default();
        assert_eq!(rows(&networks, None, &search).len(), 1 + EXPECTED);
        search.is_over = true;
        let rows = rows(&networks, None, &search);
        assert!(matches!(rows[1].shape, Shape::Nothing("No networks")));
    }

    #[test]
    fn a_password_that_cannot_be_right_is_not_sent() {
        for (security, password, is_possible) in [
            (Security::Password, "1234567", false),
            (Security::Password, "12345678", true),
            (Security::Password, &"a".repeat(63), true),
            (Security::Password, &"a".repeat(64), true),
            (Security::Password, &"x".repeat(64), false),
            (Security::NewPassword, "short", true),
            (Security::NewPassword, "", false),
        ] {
            assert_eq!(problem(security, password).is_none(), is_possible, "{password}");
        }
    }

    #[test]
    fn a_report_never_contains_the_password() {
        let field = Field { password: "secret".into(), ..Field::default() };
        let change = Change::Wifi(Box::new(point("a", Security::Password)), Some("secret".into()));
        assert!(!format!("{field:?} {change:?}").contains("secret"));
    }
}
