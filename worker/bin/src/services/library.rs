use std::path::PathBuf;

use anyhow::Context;
use prost::Message;
use virtax_init_proto::init;
use virtax_vmm as vmm;

use crate::names::MachineId;
use crate::vmm::Orders;

const WHICH: &str = "/virtax.init.Root/Which";
const REPLACE: &str = "/virtax.init.Root/Replace";
const ALREADY_THERE: &str = "virtax.vmm.AlreadyThere";

/// This worker's version of init's library: its name and its file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Library {
    pub name: String,
    pub file: PathBuf,
}

impl Library {
    /// The library `name` in the assets directory `assets`, at `init/<name>`.
    pub fn in_assets(assets: &std::path::Path, name: &str) -> Self {
        Self {
            name: name.to_owned(),
            file: assets.join("init").join(name),
        }
    }

    fn at(&self) -> String {
        format!("init/{}", self.name)
    }
}

async fn root<A: Message + Default>(
    orders: &mut Orders,
    method: &str,
    asked: impl Message,
) -> anyhow::Result<A> {
    let said = tokio_stream::iter([vmm::CallRequest {
        method: method.to_owned(),
        said: Some(vmm::Characters {
            bytes: asked.encode_to_vec(),
        }),
    }]);
    let mut req = tonic::Request::new(said);
    {
        use tracing_opentelemetry::OpenTelemetrySpanExt;
        let cx = tracing::Span::current().context();
        virtax_program::telemetry::propagate::inject_grpc(&cx, req.metadata_mut());
    }
    let asked = async {
        let answer = orders.call(req).await?.into_inner();
        crate::inside::gathered(answer, || {
            format!("the root answered {method} with something else")
        })
        .await
    };
    let bytes = tokio::time::timeout(crate::inside::TRY, asked)
        .await
        .map_err(|_| {
            anyhow::anyhow!(
                "the root did not answer {method} within {:?}",
                crate::inside::TRY
            )
        })??;
    A::decode(bytes.as_slice())
        .with_context(|| format!("the root answered {method} with something else"))
}

/// Sees that the machine of `orders` runs `library`: when its root uses
/// another, the machine's assets gain this one, under its name, and the root
/// is told to use it. The machine runs on and nothing in it is ended. Says
/// whether the library was replaced.
pub async fn ensure(
    machine: &MachineId,
    orders: &mut Orders,
    library: &Library,
) -> anyhow::Result<bool> {
    let which: init::WhichAnswer = root(orders, WHICH, init::WhichRequest {}).await?;
    if which.library == library.name {
        return Ok(false);
    }
    let gained = orders
        .gain(vmm::GainRequest {
            file: library.file.display().to_string(),
            at: library.at(),
        })
        .await;
    match gained {
        Ok(_) => {}
        Err(status)
            if virtax_program::failure_detail::<vmm::AlreadyThere>(&status, ALREADY_THERE)
                .is_some() => {}
        Err(status) => anyhow::bail!(
            "{} could not be added to the assets: {}",
            library.at(),
            status.message()
        ),
    }
    let replaced: init::ReplaceAnswer = root(
        orders,
        REPLACE,
        init::ReplaceRequest {
            library: library.name.clone(),
        },
    )
    .await?;
    tracing::info!(%machine, from = which.library, to = replaced.library, "the machine's init uses this worker's library now");
    Ok(true)
}
