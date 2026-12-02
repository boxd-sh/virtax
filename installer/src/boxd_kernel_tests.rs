use tempfile::TempDir;

use crate::kernels_tests::{changed, checked, host_module_for, install_node_as_worker, module};

const BOXD: &str = "6.17.0-boxd+";
const LISTED: [&str; 3] = ["6.17.0-42-generic", "7.0.0-44-generic", BOXD];

#[test]
fn a_worker_on_boxds_own_kernel_gets_the_module_built_for_it() {
    let unpack = TempDir::new().expect("a directory");
    for kernel in LISTED {
        module(unpack.path(), kernel);
    }
    let (ok, chosen, _) = host_module_for(unpack.path(), BOXD);
    assert!(ok);
    assert_eq!(
        chosen,
        unpack
            .path()
            .join("modules/6.17.0-boxd+/virtax_host.ko")
            .display()
            .to_string()
    );
}

#[test]
fn a_kernel_off_the_list_is_told_every_kernel_boxds_own_among_them() {
    let unpack = TempDir::new().expect("a directory");
    for kernel in LISTED {
        module(unpack.path(), kernel);
    }
    let (ok, _, said) = host_module_for(unpack.path(), "6.17.0-boxd-other+");
    assert!(!ok);
    assert_eq!(
        said,
        "this host runs kernel 6.17.0-boxd-other+, and release r1 has the host module only for kernels 6.17.0-42-generic, 6.17.0-boxd+, 7.0.0-44-generic"
    );
}

#[test]
fn the_preflight_accepts_boxds_own_kernel_when_the_release_lists_it() {
    assert_eq!(checked(BOXD, &LISTED), (true, String::new()));
    let (ok, said) = checked(BOXD, &["6.17.0-42-generic", "7.0.0-44-generic"]);
    assert!(!ok);
    assert!(
        said.ends_with(
            "this host runs kernel 6.17.0-boxd+, and release r2 has the host module only for kernels 6.17.0-42-generic, 7.0.0-44-generic"
        ),
        "{said}"
    );
}

#[test]
fn a_worker_on_boxds_own_kernel_goes_on_to_change_the_host() {
    let (_, _, calls) = install_node_as_worker(BOXD, &LISTED);
    assert!(
        changed(&calls)
            .first()
            .is_some_and(|call| call.starts_with("mkdir ")),
        "{calls:?}"
    );
}
