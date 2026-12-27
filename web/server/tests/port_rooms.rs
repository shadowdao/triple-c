//! The room for what is passed on to ports: who gets some, who waits for it, and when it is
//! there again.

use std::time::Duration;

use tokio::time::{timeout, Instant};
use triple_c_mux::{drive_connector, drive_service, Timing};
use triple_c_web::agent::{AgentClient, AgentToken, Loopback};
use triple_c_web::hub::{Hub, PortRoom, PortRooms, Registration};
use triple_c_web::memory::NoPlace;
use triple_c_web::systems::{Caller, CredentialId, State, SystemId};
use uuid::Uuid;

#[path = "common/machine.rs"]
mod machine;

use machine::{soon, stand_in, AGENT_TOKEN};

/// A machine of a new system of `owner`.
fn machine_of(owner: Uuid) -> Caller {
    Caller {
        owner,
        system: SystemId(Uuid::new_v4()),
        credential: CredentialId(Uuid::new_v4()),
        state: State::Active,
    }
}

/// A minute, for whoever has to wait at most so long.
const MINUTE: Duration = Duration::from_secs(60);

fn owners<const N: usize>() -> [Uuid; N] {
    std::array::from_fn(|_| Uuid::new_v4())
}

/// `count` streams of `owner`, all of which there has to be room for now.
async fn streams(rooms: &PortRooms, owner: Uuid, lasts: bool, count: usize) -> Vec<PortRoom> {
    let mut all = Vec::new();
    for number in 0..count {
        let room = rooms.stream(owner, lasts, Duration::ZERO).await;
        all.push(room.unwrap_or_else(|why| panic!("{number}: {why:?}")));
    }
    all
}

/// Why there is no room now.
async fn no_stream(rooms: &PortRooms, owner: Uuid, lasts: bool) -> Option<NoPlace> {
    rooms.stream(owner, lasts, Duration::ZERO).await.err()
}

#[tokio::test(start_paused = true)]
async fn lasting_ones_leave_room_for_the_others() {
    let rooms = Hub::default().ports();
    let [ann, bob, eve, dan, fay] = owners();
    let mut lasting = streams(&rooms, ann, true, 12).await;
    // At once: they do not end, so there is nothing to wait for.
    let start = Instant::now();
    let refused = rooms.stream(ann, true, MINUTE).await.err();
    assert_eq!(refused, Some(NoPlace::OfUser));
    assert_eq!(start.elapsed(), Duration::ZERO);
    let anns = streams(&rooms, ann, false, 6).await;
    drop(anns);

    lasting.extend(streams(&rooms, bob, true, 12).await);
    lasting.extend(streams(&rooms, eve, true, 12).await);
    assert_eq!(no_stream(&rooms, dan, true).await, Some(NoPlace::AtAll));
    let mut ordinary = streams(&rooms, dan, false, 6).await;
    assert_eq!(no_stream(&rooms, dan, false).await, Some(NoPlace::OfUser));
    for owner in [ann, bob, eve] {
        ordinary.extend(streams(&rooms, owner, false, 6).await);
    }
    ordinary.extend(streams(&rooms, fay, false, 4).await);
    // 64 in all.
    assert_eq!(no_stream(&rooms, fay, false).await, Some(NoPlace::AtAll));
    drop((lasting, ordinary));
    streams(&rooms, dan, true, 12).await;
}

#[tokio::test(start_paused = true)]
async fn an_answer_that_turns_out_to_last_changes_its_place() {
    let rooms = Hub::default().ports();
    let [ann, bob, eve, dan] = owners();
    let anns = streams(&rooms, ann, false, 6).await;
    assert_eq!(no_stream(&rooms, ann, false).await, Some(NoPlace::OfUser));
    // Another has it too: that of the stream itself.
    let first = anns[0].clone();
    assert_eq!(first.lasts(), Ok(()));
    assert_eq!(anns[0].lasts(), Ok(()));
    let next = streams(&rooms, ann, false, 1).await;
    // It is one lasting place, and not two.
    let mut lasting = streams(&rooms, ann, true, 11).await;
    assert_eq!(no_stream(&rooms, ann, true).await, Some(NoPlace::OfUser));
    // Whoever finds none keeps the ordinary one.
    assert_eq!(anns[1].lasts(), Err(NoPlace::OfUser));
    assert_eq!(no_stream(&rooms, ann, false).await, Some(NoPlace::OfUser));
    // It is taken for as long as anybody has it.
    drop(anns);
    assert_eq!(no_stream(&rooms, ann, true).await, Some(NoPlace::OfUser));
    drop(first);
    lasting.extend(streams(&rooms, ann, true, 1).await);

    // Nor beyond what there is for all.
    lasting.extend(streams(&rooms, bob, true, 12).await);
    lasting.extend(streams(&rooms, eve, true, 12).await);
    let dans = streams(&rooms, dan, false, 1).await;
    assert_eq!(dans[0].lasts(), Err(NoPlace::AtAll));
    drop((lasting, next));
    assert_eq!(dans[0].lasts(), Ok(()));
}

#[tokio::test(start_paused = true)]
async fn who_waits_for_a_stream_gets_the_next_one() {
    let rooms = Hub::default().ports();
    let [ann] = owners();
    let mut taken = streams(&rooms, ann, false, 6).await;
    let (served, mut order) = tokio::sync::mpsc::unbounded_channel();
    for number in 0..5 {
        let (rooms, served) = (rooms.clone(), served.clone());
        tokio::spawn(async move {
            let room = rooms.stream(ann, false, MINUTE).await;
            served.send((number, room)).unwrap();
        });
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    // Whoever comes now does not get past those who wait.
    let mut kept = Vec::new();
    for expected in 0..4 {
        drop(taken.pop());
        let late = no_stream(&rooms, ann, false).await;
        assert_eq!(late, Some(NoPlace::OfUser));
        let (number, room) = soon(order.recv()).await.unwrap();
        assert_eq!(number, expected);
        kept.push(room.unwrap());
    }
    let start = Instant::now();
    let (number, room) = soon(order.recv()).await.unwrap();
    assert_eq!((number, room.err()), (4, Some(NoPlace::OfUser)));
    assert!(start.elapsed() <= MINUTE);

    // Whoever goes away while they wait takes nothing.
    let waits = tokio::spawn({
        let rooms = rooms.clone();
        async move { rooms.stream(ann, false, MINUTE).await.is_ok() }
    });
    tokio::time::sleep(Duration::from_millis(1)).await;
    waits.abort();
    let _ = waits.await;
    drop((kept, taken));
    streams(&rooms, ann, false, 6).await;
}

/// With places of one's own, and none in all: it is the same time that is left.
#[tokio::test(start_paused = true)]
async fn nobody_waits_longer_than_they_said() {
    let rooms = Hub::default().ports();
    let others: [_; 11] = owners();
    let mut taken = Vec::new();
    for other in &others[..10] {
        taken.extend(streams(&rooms, *other, false, 6).await);
    }
    taken.extend(streams(&rooms, others[10], false, 4).await);
    let own = streams(&rooms, others[10], false, 0).await;
    let start = Instant::now();
    for lasts in [false, true] {
        let refused = rooms.stream(others[10], lasts, MINUTE).await.err();
        assert_eq!(refused, Some(NoPlace::AtAll));
    }
    assert_eq!(start.elapsed().as_secs(), 120);

    // First for one of one's own, and then for one of all.
    let mut last = taken.split_off(60);
    let rest = tokio::spawn({
        let (rooms, owner) = (rooms.clone(), others[0]);
        async move { rooms.stream(owner, false, MINUTE).await.err() }
    });
    tokio::time::sleep(Duration::from_secs(40)).await;
    // Somebody else is first for it.
    let first = tokio::spawn({
        let (rooms, owner) = (rooms.clone(), others[10]);
        async move { rooms.stream(owner, false, MINUTE).await }
    });
    tokio::time::sleep(Duration::from_millis(1)).await;
    let start = Instant::now();
    drop(taken.remove(0));
    let first = first.await.unwrap().unwrap();
    assert_eq!(rest.await.unwrap(), Some(NoPlace::AtAll));
    assert!(start.elapsed() < Duration::from_secs(21));
    last.push(first);
    drop((last, own, taken));
}

#[tokio::test(start_paused = true)]
async fn the_113th_request_waits() {
    let rooms = Hub::default().ports();
    let [ann, bob, eve] = owners();
    let mut anns: Vec<_> = (0..112).map(|_| rooms.request(ann).unwrap()).collect();
    assert_eq!(rooms.request(ann).err(), Some(NoPlace::OfUser));
    let waiting: Vec<_> = (0..32).map(|_| rooms.waiting().unwrap()).collect();
    assert_eq!(rooms.waiting().err(), Some(NoPlace::AtAll));
    let next = async {
        let next = rooms.request_soon(&waiting[0], ann, MINUTE).await;
        // Whoever has got one waits no more.
        next.unwrap()
    };
    let gives_back = async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        drop(anns.pop());
        // It is not for whoever has not waited.
        assert_eq!(rooms.request(ann).err(), Some(NoPlace::OfUser));
    };
    let (next, ()) = tokio::join!(next, gives_back);
    anns.push(next);
    let start = Instant::now();
    let none = rooms.request_soon(&waiting[1], ann, MINUTE).await;
    assert_eq!(none.err(), Some(NoPlace::OfUser));
    assert_eq!(start.elapsed().as_secs(), 60);
    drop(waiting);
    assert!(rooms.waiting().is_ok());

    // 200 in all.
    let bobs: Vec<_> = (0..88).map(|_| rooms.request(bob).unwrap()).collect();
    assert_eq!(rooms.request(bob).err(), Some(NoPlace::AtAll));
    assert_eq!(rooms.request(eve).err(), Some(NoPlace::AtAll));
    drop(anns);
    assert!(rooms.request(eve).is_ok());
    drop(bobs);
}

/// A machine whose end of a connection takes nothing from it.
fn stuck(hub: &Hub, owner: Uuid) -> (AgentClient, Registration, tokio::io::DuplexStream) {
    let (service, connector) = tokio::io::duplex(1);
    let (opener, driver) = drive_service(service, Timing::default());
    tokio::spawn(driver);
    let caller = machine_of(owner);
    let token = AgentToken::new(AGENT_TOKEN).unwrap();
    let live = hub.register(caller, opener, token).unwrap();
    hub.move_door(caller.system, triple_c_web::updates::door::Leaf::Open);
    (hub.agent(caller.system).unwrap(), live, connector)
}

#[tokio::test(start_paused = true)]
async fn streams_that_are_ending_count() {
    let hub = Hub::default();
    let rooms = hub.ports();
    let [ann] = owners();
    let (client, live, connector) = stuck(&hub, ann);
    for room in streams(&rooms, ann, false, 6).await {
        let dialing = client.dial_in(room, 3000, Loopback::V4, MINUTE);
        // Nobody answers, and whoever asked gives up.
        let gone = timeout(Duration::from_millis(10), dialing).await;
        assert!(gone.is_err());
    }
    assert_eq!(no_stream(&rooms, ann, false).await, Some(NoPlace::OfUser));
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(no_stream(&rooms, ann, false).await, Some(NoPlace::OfUser));
    // With the machine all of it is gone, also if it only vanishes: nothing comes from it
    // any more, and it does not close its end either.
    let start = Instant::now();
    let next = rooms.stream(ann, false, 2 * MINUTE).await;
    assert!(next.is_ok(), "{:?}", start.elapsed());
    streams(&rooms, ann, false, 5).await;
    drop((live, connector));
}

#[tokio::test(start_paused = true)]
async fn a_stream_gives_its_place_back_once_either_side_has_gone() {
    let hub = Hub::default();
    let rooms = hub.ports();
    let owner = Uuid::new_v4();
    let caller = machine_of(owner);
    let token = AgentToken::new(AGENT_TOKEN).unwrap();
    let (service, connector) = tokio::io::duplex(64 * 1024);
    let (opener, driver) = drive_service(service, Timing::default());
    let driver = tokio::spawn(driver);
    let machine = tokio::spawn(async move {
        let agent = stand_in("one");
        drive_connector(connector, Timing::default(), move |stream| agent(stream)).await
    });
    let _live = hub.register(caller, opener, token).unwrap();
    hub.move_door(caller.system, triple_c_web::updates::door::Leaf::Open);
    let client = hub.agent(caller.system).unwrap();
    let dials = async || {
        let mut open = Vec::new();
        for room in streams(&rooms, owner, true, 12).await {
            let channel = client.dial_in(room, 3000, Loopback::V4, MINUTE).await;
            open.push(channel.unwrap());
        }
        assert_eq!(no_stream(&rooms, owner, true).await, Some(NoPlace::OfUser));
        open
    };
    let is_free = async || {
        soon(async {
            while no_stream(&rooms, owner, true).await.is_some() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
    };
    // The browser's end is dropped: the pipe, and then the channel.
    let mut open = dials().await;
    let (ours, theirs) = tokio::io::duplex(1024);
    let joined = tokio::spawn(open.pop().unwrap().join(theirs));
    drop(ours);
    soon(joined).await.unwrap();
    is_free().await;
    drop(open);
    tokio::time::sleep(Duration::from_secs(1)).await;

    // The whole system vanishes, with somebody still at the other end.
    let mut open = dials().await;
    let (_browser, theirs) = tokio::io::duplex(1024);
    let joined = tokio::spawn(open.pop().unwrap().join(theirs));
    machine.abort();
    soon(driver).await.unwrap();
    soon(joined).await.unwrap();
    is_free().await;
    drop(open);
    streams(&rooms, owner, true, 12).await;
}
