//! Replays a COPY of a node's keep (its store of rows, state.rows, and
//! log/) from where the node would start (a snapshot set aside, else the row
//! store) to what its log has
//! committed, or to UPTO, by this build's rules, and writes the state,
//! encoded, to OUT. It prints "from F at N bytes B" and exits 0; or, when
//! this build is held up on the copy, writes the state it was held up on,
//! prints "held at N bytes B: WHY" and exits 2; it refuses a copy that
//! cannot be replayed (a log purged past where it starts) and exits 1.
//! Compare two such states with the `same` example: they are compared
//! decoded, since the state's maps encode in no fixed order.
//!
//! cargo run --release -p virtax-cluster --example replay -- COPY_OF_KEEP OUT [UPTO]

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::io::Result<()> {
    let mut args = std::env::args().skip(1);
    let (Some(keep), Some(out)) = (args.next(), args.next()) else {
        return Err(std::io::Error::other("replay COPY_OF_KEEP OUT [UPTO]"));
    };
    let upto = args
        .next()
        .map(|upto| upto.parse::<u64>().map_err(std::io::Error::other))
        .transpose()?;
    let replayed = virtax_cluster::raft::replay(std::path::Path::new(&keep), upto).await?;
    let encoded = replayed.state.encode_to_vec();
    std::fs::write(&out, &encoded)?;
    match replayed.held {
        Some(why) => {
            println!("held at {} bytes {}: {why}", replayed.at, encoded.len());
            std::process::exit(2)
        }
        None => {
            println!(
                "from {} at {} bytes {}",
                replayed
                    .from
                    .map_or_else(|| String::from("the start"), |from| from.to_string()),
                replayed.at,
                encoded.len()
            );
            Ok(())
        }
    }
}
