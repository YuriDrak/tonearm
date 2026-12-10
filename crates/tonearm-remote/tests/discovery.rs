//! mDNS round trip. Needs working multicast on the host, so it is ignored by
//! default: `cargo test -p tonearm-remote --test discovery -- --ignored`.
#![cfg(feature = "discovery")]

use std::time::Duration;
use tonearm_remote::Identity;
use tonearm_remote::discovery::{AdvertiseInfo, DiscoveryEvent, advertise, browse};

#[tokio::test]
#[ignore = "requires multicast networking"]
async fn advertised_player_is_found_with_its_txt_data() {
    let id = Identity::generate().device_id();
    let _ad = advertise(AdvertiseInfo {
        id: id.clone(),
        name: "Test Player.With Dots".into(),
        port: 47131,
        player: true,
        controller: false,
        hub: false,
        pairing_open: true,
    })
    .unwrap();
    let b = browse().unwrap();
    let found = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(DiscoveryEvent::Found(d)) = b.next().await
                && d.id.as_ref() == Some(&id)
            {
                return d;
            }
        }
    })
    .await
    .expect("found within 10 s");
    assert_eq!(found.name, "Test Player.With Dots");
    assert_eq!(found.port, 47131);
    assert_eq!(found.versions, vec![1]);
    assert!(found.player && !found.controller && found.pairing_open);
    assert!(found.addr().is_some());
}
