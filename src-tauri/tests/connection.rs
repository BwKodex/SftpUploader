//! Settings' Test connection: one connection to the saved Destination with
//! its authentication, host-key pin and key exchange policy, reported as a
//! line the window shows.

mod support;

use support::World;

#[tokio::test]
async fn a_working_destination_reports_where_and_how_it_connected() {
    let world = World::new();
    world.remote.negotiate_kex("mlkem768x25519-sha256");

    let test = world.hub().test_connection().await.unwrap();

    assert!(test.ok);
    assert_eq!(
        test.message,
        "connected to sftp.example.invalid:22 (key exchange mlkem768x25519-sha256, \
         post-quantum hybrid)"
    );
    assert_eq!(test.presented_host_key, None);
    assert_eq!(world.remote.connections(), 1);
}

#[tokio::test]
async fn a_refused_connection_reports_the_reason() {
    let world = World::new();
    world.remote.refuse_connections("connection refused");

    let test = world.hub().test_connection().await.unwrap();

    assert!(!test.ok);
    assert_eq!(
        test.message,
        "cannot connect to sftp.example.invalid:22: connection refused"
    );
}

#[tokio::test]
async fn an_unpinned_server_offers_its_host_key_to_pin() {
    let world = World::new();
    world
        .remote
        .present_host_key("SHA256:c2VydmVyLWtleS1mb3ItdGVzdHM", "MD5:00:11");

    let test = world.hub().test_connection().await.unwrap();

    assert!(!test.ok);
    assert_eq!(
        test.presented_host_key.as_deref(),
        Some("SHA256:c2VydmVyLWtleS1mb3ItdGVzdHM")
    );
}
