use std::time::{Duration, Instant};
#[tokio::main(flavor = "current_thread")]
async fn main() {
    let c = reqwest::Client::builder().user_agent("Mozilla/5.0 (compatible; page-reader/1.0)")
        .timeout(Duration::from_secs(20)).build().unwrap();
    for u in std::env::args().skip(1) {
        let t = Instant::now();
        let r = async { let r = c.get(&u).header("Accept", "text/html,*/*;q=0.8").send().await?; let (s, v) = (r.status().as_u16(), r.version()); Ok::<_, reqwest::Error>((s, v, r.bytes().await?.len())) }.await;
        let l = match r { Ok((s, v, n)) => format!("OK\t{s}\t{n}\t{v:?}"), Err(e) => format!("ERR\t{e:?}") };
        println!("{u}\t{}\t{l}", t.elapsed().as_millis());
    }
}
