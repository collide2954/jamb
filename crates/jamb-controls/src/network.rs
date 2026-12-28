//! The rows of the panel for the network, and its password field.

use std::{fmt, iter, mem};

use jamb_status::join::{self, Failure};
use jamb_status::networks::{Cable, Link, Networks, Point, Security, Tunnel, Wifi};
use jamb_status::reason;
use jamb_widgets::{Icon, status};

use crate::row::{Row, Shape, Target};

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
            Self::Wifi(point, _) => point.name.clone(),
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

pub fn rows(networks: Option<&Networks>, field: Option<&Field>) -> Vec<Row> {
    let Some(networks) = networks else {
        return vec![Shape::Nothing("Waiting for the network").alone()];
    };
    let mut groups: Vec<Vec<Row>> = Vec::new();
    if networks.page.is_some() {
        let name = "Open the login page of the network";
        groups.push(vec![Shape::Action { name, keys: String::new() }.with(Target::Page)]);
    }
    let is_alone = networks.cables.len() == 1;
    groups.push(
        networks
            .cables
            .iter()
            .map(|cable| {
                let name =
                    if is_alone { "Cable".into() } else { format!("Cable at {}", cable.name) };
                place(Icon::EthernetPort, name, &cable.link, false).with(Target::Cable(cable.id))
            })
            .collect(),
    );
    if !networks.tunnels.is_empty() {
        let tunnels = networks.tunnels.iter().map(|tunnel| {
            place(Icon::Shield, tunnel.name.clone(), &tunnel.link, false)
                .with(Target::Tunnel(tunnel.id))
        });
        groups.push(iter::once(Shape::Heading("VPN").alone()).chain(tunnels).collect());
    }
    groups.extend(networks.wifi.as_ref().map(|wifi| wifi_rows(wifi, field)));
    let rows = Row::groups(groups);
    if rows.is_empty() { vec![Shape::Nothing("No network device").alone()] } else { rows }
}

fn wifi_rows(wifi: &Wifi, field: Option<&Field>) -> Vec<Row> {
    let is_on = wifi.is_on && !wifi.is_blocked;
    let switch = Shape::Switch { name: "Wi-Fi", keys: String::new(), on: is_on };
    let mut rows = vec![switch.with(Target::Wifi)];
    if wifi.is_blocked {
        rows.push(Shape::Nothing("A switch of the computer has turned it off").alone());
    } else if is_on && wifi.points.is_empty() {
        rows.push(Shape::Nothing("Searching for networks").alone());
    } else if is_on {
        for point in &wifi.points {
            let is_new = point.profile.is_none() && point.link == Link::Off;
            let needs_password = !matches!(point.security, Security::Open | Security::Encrypted);
            let icon = status::strength(point.strength);
            let place = place(icon, point.name.clone(), &point.link, is_new && needs_password);
            rows.push(place.with(Target::Point(point.id)));
            if let Some(field) = field.filter(|field| field.id == point.id && !field.waits) {
                rows.push(Shape::Field.alone());
                rows.extend(field.problem.clone().map(|problem| Shape::Problem(problem).alone()));
            }
        }
    }
    rows
}

fn place(icon: Icon, name: String, link: &Link, locked: bool) -> Shape {
    let detail = if matches!(link, Link::Starts(_)) { "connecting" } else { "" };
    Shape::Place { icon, name, detail, chosen: matches!(link, Link::On(_)), locked }
}

/// Keeps the networks at their places while the panel is open, so that a click does not hit another one. A new network goes
/// below the one that it would follow in a new list.
pub fn keep_order(old: &Networks, new: &mut Networks) {
    let (Some(old), Some(wifi)) = (&old.wifi, &mut new.wifi) else {
        return;
    };
    let place = |points: &[Point], id| points.iter().position(|point| point.id == id);
    let sorted = mem::take(&mut wifi.points);
    let ids: Vec<u64> = sorted.iter().map(|point| point.id).collect();
    let above = iter::once(None).chain(ids.into_iter().map(Some));
    let (mut kept, new): (Vec<_>, Vec<_>) =
        above.zip(sorted).partition(|(_, point)| place(&old.points, point.id).is_some());
    kept.sort_by_key(|(_, point)| place(&old.points, point.id));
    wifi.points = kept.into_iter().map(|(_, point)| point).collect();
    for (above, point) in new {
        let index = above.and_then(|id| place(&wifi.points, id)).map_or(0, |index| index + 1);
        wifi.points.insert(index, point);
    }
}

/// Returns the change after a click on a row.
pub fn step(networks: &Networks, target: Target) -> Step {
    let links = |link: &Link, change: Change| match link {
        Link::Off => Step::Run(change),
        link => Step::Run(Change::End(link.clone())),
    };
    match target {
        Target::Page => networks.page.clone().map_or(Step::Nothing, Step::Browse),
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
                Security::Account => Step::Refuse(
                    "This network needs an account. The installer of your institution adds it.",
                ),
                Security::Old => Step::Refuse(
                    "This network uses WEP, which is not safe. Fedora does not support it.",
                ),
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
        Security::Password if !is_key && !(8..=63).contains(&password.len()) => {
            Some("The password has 8 to 63 characters")
        }
        _ if password.is_empty() => Some("The password is empty"),
        _ => None,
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

    fn names(networks: &Networks) -> String {
        networks.wifi.iter().flat_map(|wifi| &wifi.points).map(|point| &*point.name).collect()
    }

    #[test]
    fn the_networks_keep_their_places() {
        let list = |names: &str| {
            let names = names.chars().map(|name| point(&name.to_string(), Security::Open));
            networks(names.collect())
        };
        for (old, new, expected) in [
            ("", "abc", "abc"),
            ("abc", "cab", "abc"),
            ("abc", "cb", "bc"),
            ("abc", "xcab", "xabc"),
            ("abc", "caxyb", "axybc"),
        ] {
            let mut present = list(new);
            keep_order(&list(old), &mut present);
            assert_eq!(names(&present), expected, "{old} {new}");
        }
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
            (Security::Account, false, "Refuse"),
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
    fn the_field_is_below_its_network() {
        let networks = networks(vec![
            point("a", Security::Password),
            point("b", Security::Password),
            point("c", Security::Open),
        ]);
        let field = Field { id: 98, problem: Some("Too short".into()), ..Field::default() };
        let rows = rows(Some(&networks), Some(&field));
        let index = rows.iter().position(|row| matches!(row.shape, Shape::Field)).unwrap();
        assert_eq!(rows[index - 1].target, Some(Target::Point(98)));
        assert!(matches!(&rows[index + 1].shape, Shape::Problem(words) if words == "Too short"));
        assert_eq!(rows[index + 2].target, Some(Target::Point(99)));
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
            (Security::Account, "", false),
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
