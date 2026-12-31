use chrono::TimeDelta;

use super::*;

fn paths() -> (tempfile::TempDir, TrluiPaths) {
    let dir = tempfile::tempdir().unwrap();
    let paths = TrluiPaths::from_base(dir.path().join(".trlui"));
    (dir, paths)
}

fn chat(connection: &ConnectionId, title: &str, minutes_ago: i64) -> Chat {
    Chat {
        title: title.into(),
        updated_at: Utc::now() - TimeDelta::minutes(minutes_ago),
        ..Chat::new(connection.clone())
    }
}

fn loaded(paths: &TrluiPaths) -> ChatsFile {
    match load(paths).unwrap() {
        ChatsLoad::Loaded(file) => file,
        ChatsLoad::Recovered { .. } => panic!("recovered"),
    }
}

#[test]
fn a_connection_offers_its_five_newest_chats() {
    let (a, b) = (ConnectionId::new(), ConnectionId::new());
    let mut file = ChatsFile::default();
    for i in [3, 6, 1, 4, 2, 5] {
        file.chats.push(chat(&a, &format!("a{i}"), i));
    }
    file.chats.push(chat(&b, "b", 0));
    let titles: Vec<&str> = file.recent(&a).iter().map(|c| c.title.as_str()).collect();
    assert_eq!(titles, ["a1", "a2", "a3", "a4", "a5"]);
}

#[test]
fn a_removed_connection_gives_back_all_its_chats() {
    let (a, b) = (ConnectionId::new(), ConnectionId::new());
    let mut file = ChatsFile::default();
    file.chats = vec![chat(&a, "1", 1), chat(&b, "2", 2), chat(&a, "3", 3)];
    let gone = file.remove_connection(&a);
    assert_eq!(gone.len(), 2);
    assert_eq!(file.chats.len(), 1);
    assert!(file.get(&gone[0]).is_none());
    let kept = file.chats[0].id.clone();
    file.get_mut(&kept).unwrap().title = "changed".into();
    assert_eq!(file.get(&kept).unwrap().title, "changed");
}

#[test]
fn what_is_saved_loads_and_nothing_is_nothing() {
    let (_dir, paths) = paths();
    assert_eq!(loaded(&paths), ChatsFile::default());
    let mut file = ChatsFile::default();
    file.chats.push(Chat {
        model: Some("opus".into()),
        schema_sent: Some(7),
        started: true,
        ..chat(&ConnectionId::new(), "t", 0)
    });
    save(&paths, &file).unwrap();
    assert_eq!(loaded(&paths), file);
}

#[test]
fn a_newer_file_is_left_alone() {
    let (_dir, paths) = paths();
    std::fs::create_dir_all(paths.base()).unwrap();
    std::fs::write(paths.db_chats_path(), r#"{"version":2,"other":1}"#).unwrap();
    assert!(matches!(load(&paths), Err(DbStoreError::UnsupportedChats { found: 2 })));
    assert_eq!(
        std::fs::read_to_string(paths.db_chats_path()).unwrap(),
        r#"{"version":2,"other":1}"#
    );
}

#[test]
fn a_corrupt_file_is_set_aside() {
    let (_dir, paths) = paths();
    std::fs::create_dir_all(paths.base()).unwrap();
    std::fs::write(paths.db_chats_path(), "{").unwrap();
    let ChatsLoad::Recovered { file, backup } = load(&paths).unwrap() else {
        panic!("not recovered");
    };
    assert_eq!(file, ChatsFile::default());
    assert_eq!(std::fs::read_to_string(backup).unwrap(), "{");
    assert!(!paths.db_chats_path().exists());
}

#[test]
fn deleting_a_transcript_that_is_not_there_is_fine() {
    let (_dir, paths) = paths();
    let id = SessionId::new();
    delete_transcript(&paths, &id).unwrap();
    let path = paths.db_chat_transcript_path(&id);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "x").unwrap();
    delete_transcript(&paths, &id).unwrap();
    assert!(!path.exists());
}

#[test]
fn the_transcripts_have_a_private_folder() {
    let (_dir, paths) = paths();
    create_transcript_dir(&paths).unwrap();
    create_transcript_dir(&paths).unwrap();
    let path = paths.db_chat_transcript_path(&SessionId::new());
    let folder = path.parent().unwrap();
    assert!(folder.is_dir());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(folder.metadata().unwrap().permissions().mode() & 0o777, 0o700);
    }
}
