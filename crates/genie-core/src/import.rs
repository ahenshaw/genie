//! Adding the people in another GEDCOM file to a tree, beside those already
//! there. Nothing is replaced: every record from the file is renumbered so
//! that it can't collide with one in the tree, and joining the two families
//! is left to merging the people who appear in both.

use std::collections::{HashMap, HashSet};

use crate::gedcom::{self, Node, pointer_to};
use crate::model::Document;

/// What [`Document::add_from_bytes`] brought in.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Added {
    /// The new people's xrefs, as they are in the tree now.
    pub people: Vec<String>,
    pub families: usize,
    pub sources: usize,
    /// Documents and photos. Their files stay where the other file said.
    pub media: usize,
    /// Problems reading the file.
    pub warnings: Vec<String>,
}

/// Records that describe the file rather than the family.
fn kept(r: &Node) -> bool {
    r.xref.is_some() && !matches!(r.tag.as_str(), "HEAD" | "TRLR" | "SUBM" | "SUBN")
}

impl Document {
    /// Adds every person, family, source, note and document in a GEDCOM file
    /// to this tree, as one undoable step. Call it on its own, not inside
    /// `mutate`.
    pub fn add_from_bytes(&mut self, bytes: &[u8]) -> Added {
        let (other, warnings) = Document::from_bytes(bytes);
        Added { warnings, ..self.add_from(&other) }
    }

    /// Like [`Document::add_from_bytes`], for a tree already read (and,
    /// say, with its document paths rebased to this tree's folder).
    pub fn add_from(&mut self, other: &Document) -> Added {
        let mut records: Vec<Node> = other.records().iter().filter(|r| kept(r)).cloned().collect();

        // New numbers, the same letters: the other file's I1 might become I412.
        let mut taken: HashSet<String> = self.records().iter().filter_map(|r| r.xref.clone()).collect();
        let mut next: HashMap<String, u64> = HashMap::new();
        let mut renumber: HashMap<String, String> = HashMap::new();
        for r in &records {
            let old = r.xref.clone().expect("kept records have an xref");
            let prefix: String = old.chars().take_while(|c| !c.is_ascii_digit()).collect();
            let prefix = if prefix.is_empty() { r.tag.chars().take(1).collect() } else { prefix };
            let n = next.entry(prefix.clone()).or_insert_with(|| taken.iter().filter_map(|x| x.strip_prefix(prefix.as_str())?.parse::<u64>().ok()).max().unwrap_or(0));
            let new = loop {
                *n += 1;
                let x = format!("{prefix}{n}");
                if !taken.contains(&x) {
                    break x;
                }
            };
            taken.insert(new.clone());
            renumber.insert(old, new);
        }

        // One pass, so a new number that was also an old one isn't renamed twice.
        fn walk(n: &mut Node, renumber: &HashMap<String, String>) {
            for c in &mut n.children {
                if let Some(p) = gedcom::as_pointer(&c.value) {
                    match renumber.get(p) {
                        Some(new) => c.value = pointer_to(new),
                        // Points at something left out (a submitter) or missing.
                        None => c.value.clear(),
                    }
                }
                walk(c, renumber);
            }
        }
        for r in &mut records {
            r.xref = r.xref.as_ref().map(|x| renumber[x].clone());
            walk(r, &renumber);
            drop_empty_links(r);
        }

        let mut added = Added::default();
        for r in &records {
            match r.tag.as_str() {
                "INDI" => added.people.push(r.xref.clone().unwrap_or_default()),
                "FAM" => added.families += 1,
                "SOUR" => added.sources += 1,
                "OBJE" => added.media += 1,
                _ => {}
            }
        }
        if !records.is_empty() {
            self.mutate(|d| d.records_mut().extend(records));
        }
        added
    }
}

/// Removes links whose target was left out, such as `1 SUBM` lines, or
/// that pointed at nothing in the file.
fn drop_empty_links(n: &mut Node) {
    const LINKS: [&str; 12] = ["SUBM", "FAMC", "FAMS", "HUSB", "WIFE", "CHIL", "ASSO", "ALIA", "SOUR", "NOTE", "OBJE", "REPO"];
    n.children.retain(|c| !(c.value.is_empty() && c.children.is_empty() && LINKS.contains(&c.tag.as_str())));
    for c in &mut n.children {
        drop_empty_links(c);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OURS: &str = "0 HEAD\n0 @I1@ INDI\n1 NAME Andy /Henshaw/\n1 FAMS @F1@\n0 @I2@ INDI\n1 NAME Beth /Lee/\n1 FAMS @F1@\n0 @F1@ FAM\n1 HUSB @I1@\n1 WIFE @I2@\n0 TRLR\n";
    const THEIRS: &str = "0 HEAD\n1 SUBM @U1@\n0 @U1@ SUBM\n1 NAME Someone\n0 @I1@ INDI\n1 NAME Beth /Lee/\n1 FAMC @F1@\n1 SOUR @S1@\n0 @I2@ INDI\n1 NAME Carl /Lee/\n1 FAMS @F1@\n1 SUBM @U1@\n0 @I3@ INDI\n1 NAME Dora /Kay/\n1 FAMS @F1@\n0 @F1@ FAM\n1 HUSB @I2@\n1 WIFE @I3@\n1 CHIL @I1@\n0 @S1@ SOUR\n1 TITL Census\n0 TRLR\n";

    #[test]
    fn adds_beside_what_is_there_and_keeps_the_links() {
        let (mut doc, _) = Document::from_bytes(OURS.as_bytes());
        let added = doc.add_from_bytes(THEIRS.as_bytes());
        assert_eq!(added.people, ["I3", "I4", "I5"]);
        assert_eq!((added.families, added.sources), (1, 1));
        assert_eq!(doc.people().len(), 5);
        // Ours are untouched.
        assert_eq!(doc.spouse_families("I1"), ["F1"]);
        assert_eq!(doc.wife("F1").as_deref(), Some("I2"));
        // Theirs are renumbered and still a family.
        assert_eq!(doc.father("I3").as_deref(), Some("I4"));
        assert_eq!(doc.mother("I3").as_deref(), Some("I5"));
        assert_eq!(doc.record("I3").unwrap().child_value("SOUR"), "@S1@");
        assert!(crate::sync::dangling(doc.records()).is_empty());
        // The submitter is left out, and so are links to it.
        assert!(!doc.records().iter().any(|r| r.tag == "SUBM"));
        assert!(doc.record("I4").unwrap().child("SUBM").is_none());
        // One step to undo.
        assert!(doc.undo());
        assert_eq!(doc.people().len(), 2);
    }

    #[test]
    fn numbers_never_collide_even_when_shuffled() {
        let (mut doc, _) = Document::from_bytes(b"0 HEAD\n0 @I2@ INDI\n1 NAME A /B/\n0 TRLR\n");
        let added = doc.add_from_bytes(b"0 @I3@ INDI\n1 NAME C /D/\n1 ASSO @I2@\n0 @I2@ INDI\n1 NAME E /F/\n");
        assert_eq!(added.people, ["I3", "I4"]);
        // The other file's I2 is our I4 now, not our own I2.
        assert_eq!(doc.record("I3").unwrap().child_value("ASSO"), "@I4@");
    }
}

#[cfg(test)]
mod sample_check {
    use crate::model::Document;
    use std::collections::HashSet;

    #[test]
    fn the_sample_added_to_itself_finds_everyone_twice() {
        let (mut doc, _) = Document::from_bytes(crate::SAMPLE_GED);
        let before = doc.people().len();
        let added = doc.add_from_bytes(crate::SAMPLE_GED);
        assert_eq!(added.people.len(), before);
        assert!(crate::sync::dangling(doc.records()).is_empty());
        let new: HashSet<String> = added.people.into_iter().collect();
        let across = crate::dedup::find_duplicate_people(&doc, &HashSet::new()).into_iter().filter(|c| new.contains(&c.a) != new.contains(&c.b) && c.likely()).count();
        // Most; a few sample people have too little recorded to be sure of.
        assert!(across >= before * 3 / 4, "{across} of {before}");
    }
}
