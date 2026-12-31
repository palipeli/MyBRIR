//! Which files of ASH-Toolset there are to download, with their sizes and sums, for the version that comes with the app
//! and for newer ones; and who made them. `tools/datasets.py` writes the two files read here.

use std::borrow::Cow;

use serde::Deserialize;

/// First the commit, then a line for each file: git's sum, bytes, path.
const OURS: &str = include_str!("files.txt");
const CREDITS: &str = include_str!("credits.json");

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Kind {
    Rooms,
    Heads,
    /// What every generation needs: headphones, targets, low frequencies, the catalog.
    Tables,
}

pub const KINDS: [Kind; 3] = [Kind::Rooms, Kind::Heads, Kind::Tables];

/// The files the app reads, by their path. The same choice as in `tools/datasets.py`.
pub fn kind_of(path: &str) -> Option<Kind> {
    let p = path.strip_prefix("data/interim/")?;
    let table = |n: &str| n.strip_prefix("lf_brir/lf_brir_dataset_").and_then(|r| r.strip_suffix(".npy")).is_some_and(|l| l.len() == 1 && ("a"..="p").contains(&l));
    if p.strip_prefix("reverberation/datasets/AS-").is_some_and(|r| r.ends_with(".npy") && !r.contains('/')) {
        Some(Kind::Rooms)
    } else if p.starts_with("hrir/dh/h/") && p.ends_with(".npy") {
        Some(Kind::Heads)
    } else if table(p) || matches!(p, "room_targets/room_targets_firs.npy" | "headphone_comp/headphone_ear_comp_dataset.npy" | "loudness_comp/loudness_comp_dataset.npy"
        | "low_frequency_roll-off_compensation.wav" | "hrir/intrp/hrir_averaged_reference.npy" | "hrir/hrir_metadata.csv" | "reverberation/reverberation_metadata_v3.csv")
    {
        Some(Kind::Tables)
    } else {
        None
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Entry<'a> {
    pub kind: Kind,
    pub path: &'a str,
    pub sum: &'a str,
    pub size: u64,
}

/// The files of one version.
pub struct List(Cow<'static, str>);

impl List {
    pub fn ours() -> List {
        List(OURS.into())
    }

    /// As kept on the disk; nothing if it is damaged.
    pub fn read(text: String) -> Option<List> {
        let list = List(text.into());
        let lines = list.0.lines().count();
        (is_sum(list.commit()) && lines > 1 && list.files().count() == lines - 1).then_some(list)
    }

    /// GitHub's answer for the tree `data/interim` of a commit.
    pub fn of_tree(commit: &str, answer: &[u8]) -> Result<List, String> {
        #[derive(Deserialize)]
        struct Tree {
            truncated: bool,
            tree: Vec<Node>,
        }
        #[derive(Deserialize)]
        struct Node {
            path: String,
            sha: String,
            #[serde(default)]
            size: u64,
        }
        let tree: Tree = serde_json::from_slice(answer).map_err(|e| format!("GitHub's list of files could not be read: {e}"))?;
        if tree.truncated {
            return Err("GitHub's list of files is not complete".into());
        }
        let mut text = format!("{commit}\n");
        for n in tree.tree {
            let path = format!("data/interim/{}", n.path);
            if kind_of(&path).is_some() && is_sum(&n.sha) && !path.contains(['\n', '\r']) && !path.split('/').any(|p| p == "..") {
                text.push_str(&format!("{} {} {path}\n", n.sha, n.size));
            }
        }
        List::read(text).ok_or_else(|| "GitHub's list has none of the files used here".into())
    }

    pub fn text(&self) -> &str {
        &self.0
    }

    pub fn commit(&self) -> &str {
        self.0.lines().next().unwrap_or("")
    }

    pub fn files(&self) -> impl Iterator<Item = Entry<'_>> {
        self.0.lines().skip(1).filter_map(|l| {
            let (sum, rest) = l.split_once(' ')?;
            let (size, path) = rest.split_once(' ')?;
            is_sum(sum).then_some(Entry { kind: kind_of(path)?, path, sum, size: size.parse().ok()? })
        })
    }

    pub fn find(&self, path: &str) -> Option<Entry<'_>> {
        self.files().find(|e| e.path == path)
    }

    /// What is new or another file in `newer`.
    pub fn changed<'a>(&self, newer: &'a List) -> Vec<Entry<'a>> {
        newer.files().filter(|n| self.find(n.path).is_none_or(|o| o.sum != n.sum)).collect()
    }
}

/// 40 digits and small letters a to f: also safe as the name of a file.
pub fn is_sum(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[derive(Deserialize)]
pub struct Credits {
    /// Source, citation, link, the rooms' codes.
    pub rooms: Vec<(String, String, String, Vec<String>)>,
    /// By dataset: attribution and licence.
    pub listeners: std::collections::BTreeMap<String, Vec<(String, String)>>,
}

pub fn credits() -> Credits {
    serde_json::from_str(CREDITS).expect("tested")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn our_list_is_whole_and_of_the_commit_in_use() {
        let l = List::ours();
        assert_eq!(l.commit(), crate::app::ash_data::COMMIT);
        assert_eq!(l.files().count(), OURS.lines().count() - 1);
        let of = |k| l.files().filter(|f| f.kind == k).fold((0, 0), |(n, s), f| (n + 1, s + f.size));
        assert_eq!((of(Kind::Rooms), of(Kind::Heads), of(Kind::Tables).0), ((199, 605_967_360), (18, 66_357_504), 23));
        assert!(List::read(OURS.into()).is_some() && List::read(OURS.replacen("npy", "exe", 1)).is_none() && List::read(String::new()).is_none());
        let c = credits();
        assert_eq!(c.rooms.iter().map(|r| r.3.len()).sum::<usize>(), 199);
        assert_eq!(c.listeners.len(), 25);
    }

    #[test]
    fn a_newer_version_differs_in_what_changed() {
        let sum = |c: char| c.to_string().repeat(40);
        let node = |p: &str, c: char| format!(r#"{{"path":"{p}","sha":"{}","size":7,"type":"blob"}}"#, sum(c));
        let tree = |nodes: &[String], cut: bool| format!(r#"{{"truncated":{cut},"tree":[{}]}}"#, nodes.join(","));
        let old = List::of_tree(&sum('a'), tree(&[node("reverberation/datasets/AS-001.npy", '1'), node("reverberation/datasets/AS-002.npy", '2'), node("x/y.npy", '3')], false).as_bytes()).unwrap();
        let new = List::of_tree(&sum('b'), tree(&[node("reverberation/datasets/AS-001.npy", '1'), node("reverberation/datasets/AS-002.npy", '4'), node("hrir/dh/h/A B/c.npy", '5')], false).as_bytes()).unwrap();
        assert_eq!((old.commit().len(), old.files().count()), (40, 2));
        assert_eq!(old.changed(&new).iter().map(|e| e.path).collect::<Vec<_>>(), ["data/interim/reverberation/datasets/AS-002.npy", "data/interim/hrir/dh/h/A B/c.npy"]);
        assert!(List::of_tree(&sum('b'), tree(&[node("reverberation/datasets/AS-001.npy", '1')], true).as_bytes()).is_err());
        assert!(List::of_tree(&sum('b'), tree(&[node("hrir/dh/h/../../c.npy", '5')], false).as_bytes()).is_err());
        assert!(List::of_tree(&sum('b'), b"{\"message\":\"rate limit\"}").is_err());
    }
}
