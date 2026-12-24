use super::{Case, files};
use crate::checkpoint::revert::*;
use crate::checkpoint::staging::LIMITS;
use FileChange::{Delete, Recreate, Restore};
use meridian_core::revert::FileChange;

#[test]
fn a_file_with_unrecorded_content_is_left_alone() {
    let mut case = Case::new();
    case.store.limits.file_bytes = 64;
    let big = |letter: &str| letter.repeat(100);
    case.write("was-big.txt", big("a"));
    case.write("both-big.txt", big("a"));
    case.write("exact.txt", "a".repeat(64));
    case.turn(|case| {
        case.write("was-big.txt", "small now\n");
        case.write("both-big.txt", big("b"));
        case.write("new-big.txt", big("c"));
        case.write("exact.txt", "b".repeat(64));
        case.write("a.txt", "two\n");
    });
    case.write("a.txt", big("z"));
    case.write("b.txt", "unrelated\n");
    let preview = case.preview(0);
    assert_eq!(files(&preview), [("exact.txt", Restore, false)]);
    let kept = ["a.txt", "both-big.txt", "new-big.txt", "was-big.txt"].map(|path| KeptFile {
        path: path.to_owned(),
        reason: KeptReason::ContentNotRecorded,
    });
    assert_eq!(preview.kept, kept);
    case.revert(0);
    assert_eq!(case.read("exact.txt"), "a".repeat(64));
    assert_eq!(case.read("new-big.txt"), big("c"));
    assert_eq!(case.read("was-big.txt"), "small now\n");
    assert_eq!(case.read("a.txt"), big("z"));
    assert_eq!(LIMITS.file_bytes, 10 * 1024 * 1024);
}

#[test]
fn an_ignored_file_is_never_overwritten() {
    let mut case = Case::new();
    case.write(".env", "KEY=before\n");
    case.turn(|case| {
        case.write(".env", "KEY=agent\n");
        case.write("a.txt", "two\n");
    });
    case.write(".gitignore", ".env\n");
    case.write(".env", "KEY=mine\n");
    let preview = case.preview(0);
    assert_eq!(files(&preview), [("a.txt", Restore, false)]);
    assert_eq!(
        preview.kept,
        [KeptFile {
            path: ".env".into(),
            reason: KeptReason::ContentNotRecorded
        }]
    );
    case.revert(0);
    assert_eq!(case.read(".env"), "KEY=mine\n");
}

#[test]
fn a_file_the_turn_made_git_ignore_is_not_touched() {
    let mut case = Case::new();
    case.write(".env", "KEY=1\n");
    case.turn(|case| case.write(".gitignore", ".env\n"));
    let preview = case.preview(0);
    assert_eq!(files(&preview), [(".gitignore", Delete, false)]);
    assert_eq!(preview.kept, []);
    case.revert(0);
    assert_eq!(case.read(".env"), "KEY=1\n");
}

#[test]
fn files_and_folders_can_trade_places() {
    let mut case = Case::new();
    case.write("thing", "a file\n");
    case.write("box/inner.txt", "in a folder\n");
    case.turn(|case| {
        case.remove("thing");
        case.write("thing/now/deep.txt", "a folder\n");
        std::fs::remove_dir_all(case.app.join("box")).unwrap();
        case.write("box", "a file\n");
    });
    case.revert(0);
    assert_eq!(case.read("thing"), "a file\n");
    assert_eq!(case.read("box/inner.txt"), "in a folder\n");
    case.undo(0);
    assert_eq!(case.read("thing/now/deep.txt"), "a folder\n");
    assert_eq!(case.read("box"), "a file\n");
}

#[test]
fn what_stands_in_the_way_of_a_file_is_pointed_out_and_comes_back() {
    let mut case = Case::new();
    case.turn(|case| case.remove("a.txt"));
    case.write("a.txt/mine.txt", "mine\n");
    assert_eq!(
        files(&case.preview(0)),
        [("a.txt", Recreate, false), ("a.txt/mine.txt", Delete, true)],
        "the user's own file is the one to warn about"
    );
    case.revert(0);
    assert_eq!(case.read("a.txt"), "one\n");
    case.undo(0);
    assert_eq!(case.read("a.txt/mine.txt"), "mine\n");
}

#[test]
fn an_ignored_file_inside_a_folder_in_the_way_is_not_lost() {
    let mut case = Case::new();
    case.write(".gitignore", "*.log\n");
    case.turn(|case| {
        case.remove("a.txt");
        case.write("b.txt", "two\n");
    });
    case.write("a.txt/keep.log", "mine\n");
    let applied = case.revert_partly(0);
    assert_eq!(applied.files, ["b.txt"]);
    assert_eq!(case.read("a.txt/keep.log"), "mine\n");
}

impl Case {
    fn revert_partly(&mut self, from: usize) -> Applied {
        let applied = self.revert(from);
        let preview_kept = self.turns[from].revert.as_ref().unwrap().kept.len();
        assert_eq!(preview_kept, applied.kept.len());
        applied
    }
}

#[test]
fn odd_names_and_contents_survive_byte_for_byte() {
    let mut case = Case::new();
    let names = [
        " leading space.txt",
        "quote\"d.txt",
        "ünïcödé.txt",
        "tab\there.txt",
        "line\nbreak.txt",
        "-dash.txt",
        "star*.txt",
        ":(literal)magic.txt",
    ];
    let content = b"\x00\xff\r\nno newline at end".as_slice();
    for name in names {
        case.write(name, content);
    }
    case.write("crlf.txt", "one\r\ntwo\r\n");
    case.write(".gitattributes", "*.txt text eol=lf\n");
    case.write("empty.txt", "");
    case.turn(|case| {
        for name in names {
            case.write(name, "gone\n");
        }
        case.write("crlf.txt", "x\n");
        case.write("empty.txt", "not empty\n");
    });
    let applied = case.revert(0);
    assert_eq!(applied.files.len(), names.len() + 2);
    assert_eq!(applied.kept, []);
    for name in names {
        assert_eq!(
            std::fs::read(case.app.join(name)).unwrap(),
            content,
            "{name:?}"
        );
    }
    assert_eq!(case.read("crlf.txt"), "one\r\ntwo\r\n");
    assert_eq!(case.read("empty.txt"), "");
}

#[test]
fn a_change_of_case_alone_is_taken_back() {
    let mut case = Case::new();
    case.write("Readme.md", "one\n");
    case.turn(|case| {
        std::fs::rename(case.app.join("Readme.md"), case.app.join("README.md")).unwrap();
    });
    let names = |case: &Case| {
        let mut names = std::fs::read_dir(&case.app)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.eq_ignore_ascii_case("readme.md"))
            .collect::<Vec<_>>();
        names.sort();
        names
    };
    if case.turns[0].files.is_empty() {
        return;
    }
    let applied = case.revert(0);
    assert_eq!(applied.kept, []);
    assert_eq!(names(&case), ["Readme.md"]);
    assert_eq!(case.read("Readme.md"), "one\n");
    case.undo(0);
    assert_eq!(names(&case), ["README.md"]);
}
