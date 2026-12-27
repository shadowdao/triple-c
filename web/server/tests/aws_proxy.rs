//! That neither AWS nor what says who this service is there is asked through a proxy of the
//! environment. In a test binary of its own, which has the whole process's environment.

use std::time::Duration;

use tokio::net::TcpListener;
use triple_c_web::aws::{Partition, RoleArn, Way};

mod common;

use common::aws::{key, region, whose, Aws};

#[tokio::test(flavor = "multi_thread")]
async fn no_proxy_is_asked() {
    let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", proxy.local_addr().unwrap());
    for name in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
        std::env::set_var(name, &address);
        std::env::set_var(name.to_lowercase(), &address);
    }
    let aws = Aws::start().await;
    let sts = aws.sts_on_ecs(Duration::from_secs(20));
    let (key, at) = (key(), region("eu-central-1"));
    let role = RoleArn::parse("arn:aws:iam::123456789012:role/fake", Partition::Aws).unwrap();
    let asked = async {
        for way in [Way::Key(&key), Way::OwnAndRole(&role)] {
            sts.issue(&at, way, "{}", whose(1, 1)).await.unwrap();
        }
    };
    tokio::select! {
        _ = proxy.accept() => panic!("a proxy was asked"),
        () = asked => {}
    }
    assert_eq!(aws.metadata_calls().len(), 1);
}
