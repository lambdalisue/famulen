//! How what a turn read in confidence is told to the owner: a line that names
//! a few of each kind, riskiest first, and the whole of it by kind.

use std::collections::{BTreeMap, BTreeSet};

use super::taint::{Kind, Taint};

/// How many of a kind the line names before it says how many more there are.
const NAMED: usize = 2;

/// The kinds the owner is told of, riskiest to let out first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Group {
    Vault,
    People,
    Belongings,
    Rooms,
    Internal,
    Connections,
    Own,
    Earlier,
}

impl Group {
    fn of(taint: &Taint) -> Self {
        match taint.kind {
            Kind::Vault => Self::Vault,
            Kind::People => Self::People,
            Kind::Belongings => Self::Belongings,
            Kind::Internal => Self::Internal,
            Kind::Earlier => Self::Earlier,
            Kind::Private if !taint.place.is_empty() => Self::Rooms,
            Kind::Private if !taint.connection.is_empty() => Self::Connections,
            Kind::Private => Self::Own,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Vault => "金庫",
            Self::People => "人に関わる記録や記憶",
            Self::Belongings => "持ち物や契約の記録",
            Self::Rooms => "公開でない場",
            Self::Internal => "ワークスペースの中だけの場",
            Self::Connections => "つなぎ先から読んだもの",
            Self::Own => "Famulen の控えなど",
            Self::Earlier => "前の話",
        }
    }

    fn unit(self) -> &'static str {
        match self {
            Self::Rooms | Self::Internal => "か所",
            _ => "件",
        }
    }

    /// Whether the line names some of them. Famulen's own notes are many and
    /// tell the owner little by name.
    fn named(self) -> bool {
        self != Self::Own
    }
}

/// What the owner is told of what was read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Told {
    /// One line, as in 「人に関わる記録や記憶 3 件（A、B ほか）、…」.
    pub(super) line: String,
    /// Each kind with all it holds, one a line, when the line leaves some out.
    pub(super) list: Vec<String>,
}

pub(super) fn told(taints: &BTreeSet<Taint>) -> Told {
    let groups: BTreeMap<Group, Vec<String>> = {
        let mut read: BTreeMap<Group, BTreeMap<String, Bearers>> = BTreeMap::new();
        for taint in taints {
            let Named { name, what, which } = name_of(taint);
            let group = read.entry(Group::of(taint)).or_default();
            let whiches = group.entry(name).or_default().entry(what).or_default();
            whiches.extend(which);
        }
        read.into_iter()
            .map(|(group, names)| (group, told_apart(names)))
            .collect()
    };
    let mut hidden = false;
    let line = groups
        .iter()
        .map(|(group, names)| {
            let count = names.len();
            if *group == Group::Earlier {
                return group.name().to_owned();
            }
            let amount = format!("{} {count} {}", group.name(), group.unit());
            if !group.named() {
                hidden = true;
                return amount;
            }
            let shown: Vec<&str> = names.iter().take(NAMED).map(String::as_str).collect();
            let more = if count > NAMED {
                hidden = true;
                " ほか"
            } else {
                ""
            };
            format!("{amount}（{}{more}）", shown.join("、"))
        })
        .collect::<Vec<_>>()
        .join("、");
    let list = match hidden {
        false => Vec::new(),
        true => groups
            .iter()
            .filter(|(group, _)| **group != Group::Earlier)
            .map(|(group, names)| {
                let all: Vec<&str> = names.iter().map(String::as_str).collect();
                format!(
                    "{}（{} {}）：{}",
                    group.name(),
                    names.len(),
                    group.unit(),
                    all.join("、")
                )
            })
            .collect(),
    };
    Told { line, list }
}

/// Those that bear a name: by what each is, which ones of that.
type Bearers = BTreeMap<String, BTreeSet<String>>;

/// Each name once, but a name that more than one thing bears is told with
/// which one each is.
fn told_apart(names: BTreeMap<String, Bearers>) -> Vec<String> {
    names
        .into_iter()
        .flat_map(|(name, bearers)| {
            let tags: Vec<String> = bearers
                .into_iter()
                .flat_map(|(what, whiches)| match whiches.is_empty() {
                    true => vec![what],
                    false => whiches.into_iter().collect(),
                })
                .collect();
            match tags.len() {
                0 | 1 => vec![name],
                _ => tags
                    .into_iter()
                    .map(|tag| format!("{name}（{tag}）"))
                    .collect(),
            }
        })
        .collect()
}

/// What a taint is called among the others of its kind.
struct Named {
    name: String,
    /// What it is, as its label says around the name.
    what: String,
    /// Which one of that name and that kind it is, when that is known.
    which: Option<String>,
}

/// A channel is told apart by its workspace, anything else read through a
/// connection by the connection and the place in it, a record by its code.
/// The same record read with and without its code is told once.
fn name_of(taint: &Taint) -> Named {
    let label = taint.label.as_str();
    let named = |name: &str, what: &str, which: Option<String>| Named {
        name: name.to_owned(),
        what: what.to_owned(),
        which,
    };
    if let Some(room) = label
        .strip_prefix("公開でない場 ")
        .and_then(|l| l.strip_suffix(" の内容"))
    {
        let which = (!taint.connection.is_empty()).then(|| taint.connection.clone());
        return named(room, "", which);
    }
    let (what, name) = last_quoted(label)
        .filter(|(_, n)| !n.is_empty())
        .unwrap_or(("", label));
    if !taint.connection.is_empty() {
        let which = [taint.connection.as_str(), taint.place.as_str()]
            .into_iter()
            .filter(|w| !w.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        return named(name, what, Some(which));
    }
    match name.strip_suffix('）').and_then(|n| n.rsplit_once('（')) {
        Some((title, code)) if !title.is_empty() && is_code(code) => {
            named(title, what, Some(code.to_owned()))
        }
        _ => named(name, what, None),
    }
}

/// Whether `text` is shaped as a record's code: the kind's word, a hyphen, and
/// the end of the record's ID.
fn is_code(text: &str) -> bool {
    text.rsplit_once('-').is_some_and(|(word, end)| {
        !word.is_empty()
            && word.chars().all(|c| c.is_ascii_lowercase() || c == '-')
            && end.len() >= 6
            && end
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    })
}

/// What comes before the last 「」 of `label`, and what it holds, brackets
/// nested in it included.
fn last_quoted(label: &str) -> Option<(&str, &str)> {
    let close = label.rfind('」')?;
    let mut depth = 0;
    for (at, c) in label[..close].char_indices().rev() {
        match c {
            '」' => depth += 1,
            '「' if depth == 0 => {
                return Some((&label[..at], &label[at + '「'.len_utf8()..close]));
            }
            '「' => depth -= 1,
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slack::web::Room;

    fn room(name: &str) -> Taint {
        let room = Room {
            name: name.into(),
            private: Some(true),
            ..Room::default()
        };
        Taint::room("w1", &format!("G-{name}"), &room)
    }

    fn party(name: &str) -> Taint {
        Taint::new(Kind::People, format!("相手の記録「{name}」"))
    }

    #[test]
    fn a_few_are_named_in_full_and_need_no_list() {
        let told = told(&BTreeSet::from([party("A"), room("hr")]));
        assert_eq!(
            told.line,
            "人に関わる記録や記憶 1 件（A）、公開でない場 1 か所（#hr）"
        );
        assert_eq!(told.list, Vec::<String>::new());
    }

    #[test]
    fn the_riskiest_kinds_come_first_and_each_names_two() {
        let taints = BTreeSet::from([
            room("a"),
            room("b"),
            room("c"),
            Taint::new(Kind::Private, "Famulen の控え（x）"),
            Taint::new(Kind::Private, "Famulen の控え（y）"),
            Taint::new(Kind::Belongings, "契約の記録「C」"),
            Taint::of_connection("gh", "の内容"),
            Taint::new(Kind::Vault, "金庫の一覧"),
            Taint::earlier(),
        ]);
        assert_eq!(
            told(&taints).line,
            "金庫 1 件（金庫の一覧）、持ち物や契約の記録 1 件（C）、\
             公開でない場 3 か所（#a、#b ほか）、つなぎ先から読んだもの 1 件（gh）、\
             Famulen の控えなど 2 件、前の話"
        );
    }

    #[test]
    fn what_the_line_leaves_out_is_listed_by_kind() {
        let taints = BTreeSet::from([
            room("a"),
            room("b"),
            room("c"),
            Taint::new(Kind::Private, "Famulen の控え（x）"),
            Taint::earlier(),
        ]);
        assert_eq!(
            told(&taints).list,
            [
                "公開でない場（3 か所）：#a、#b、#c",
                "Famulen の控えなど（1 件）：Famulen の控え（x）",
            ]
        );
    }

    #[test]
    fn the_same_record_read_with_and_without_its_code_is_told_once() {
        let taints = BTreeSet::from([party("A（party-aaaaaa）"), party("A"), party("B")]);
        assert_eq!(told(&taints).line, "人に関わる記録や記憶 2 件（A、B）");
    }

    #[test]
    fn different_ones_of_the_same_name_are_told_apart() {
        let other = Room {
            name: "hr".into(),
            private: Some(true),
            ..Room::default()
        };
        let taints = BTreeSet::from([
            party("A（party-aaaaaa）"),
            party("A（party-bbbbbb）"),
            party("A"),
            room("hr"),
            Taint::room("w2", "G-other", &other),
        ]);
        assert_eq!(
            told(&taints).line,
            "人に関わる記録や記憶 2 件（A（party-aaaaaa）、A（party-bbbbbb））、\
             公開でない場 2 か所（#hr（w1）、#hr（w2））"
        );
    }

    #[test]
    fn repositories_read_through_one_connection_are_told_apart() {
        let taints = BTreeSet::from([
            Taint::of_connection("gh", "の内容").in_place("o/a"),
            Taint::of_connection("gh", "の内容").in_place("o/b"),
        ]);
        assert_eq!(
            told(&taints).line,
            "公開でない場 2 か所（gh（gh o/a）、gh（gh o/b））"
        );
    }

    #[test]
    fn connections_of_the_same_name_are_told_apart() {
        let taints = BTreeSet::from([
            Taint::named("c1", "GitHub", "の内容").in_place("o/a"),
            Taint::named("c2", "GitHub", "の内容").in_place("o/a"),
            Taint::named("c1", "Linear", "の内容"),
            Taint::named("c2", "Linear", "の内容"),
        ]);
        assert_eq!(
            told(&taints).line,
            "公開でない場 2 か所（GitHub（c1 o/a）、GitHub（c2 o/a））、\
             つなぎ先から読んだもの 2 件（Linear（c1）、Linear（c2））"
        );
    }

    #[test]
    fn rooms_without_a_name_are_told_apart() {
        let taints = BTreeSet::from([room(""), Taint::room("w1", "G-other", &Room::default())]);
        assert_eq!(
            told(&taints).line.split('（').next(),
            Some("公開でない場 2 か所")
        );
    }

    #[test]
    fn brackets_at_the_end_of_a_title_are_a_code_only_when_shaped_as_one() {
        let taints = BTreeSet::from([party("A（東京）"), party("A（party-aaaaaa）"), party("A")]);
        assert_eq!(
            told(&taints).line,
            "人に関わる記録や記憶 2 件（A、A（東京））"
        );
    }

    #[test]
    fn records_of_different_kinds_with_the_same_title_are_told_apart() {
        let taints = BTreeSet::from([
            Taint::new(Kind::Belongings, "物の記録「AWS」"),
            Taint::new(Kind::Belongings, "契約の記録「AWS」"),
        ]);
        assert_eq!(
            told(&taints).line,
            "持ち物や契約の記録 2 件（AWS（契約の記録）、AWS（物の記録））"
        );
    }

    #[test]
    fn a_name_with_brackets_in_it_is_told_whole() {
        let taints = BTreeSet::from([party("株式会社「A」（party-aaaaaa）")]);
        assert_eq!(
            told(&taints).line,
            "人に関わる記録や記憶 1 件（株式会社「A」）"
        );
    }

    #[test]
    fn a_label_without_a_name_is_told_as_it_is() {
        for (label, name) in [
            ("相手の記録の一覧", "相手の記録の一覧"),
            ("「契約」の記録「X」", "X"),
            ("公開でない場の内容", "公開でない場の内容"),
            ("「Slack」の公開のチャンネルの内容", "Slack"),
        ] {
            assert_eq!(name_of(&Taint::new(Kind::Private, label)).name, name);
        }
    }
}
