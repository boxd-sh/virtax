pub mod proto {
    pub mod init {
        tonic::include_proto!("virtax.init");
    }

    pub use virtax_cluster_proto as cluster;

    pub mod echo {
        tonic::include_proto!("virtax.echo");
    }
}
