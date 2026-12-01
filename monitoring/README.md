# Virtax Grafana Dashboards

Four Grafana dashboards tailored to Virtax's OTLP telemetry (`Prometheus` + `Loki` + `Tempo`):

| Dashboard | UID | What it shows |
| --- | --- | --- |
| [virtax-overview.json](dashboards/virtax-overview.json) | `virtax-overview` | Headline fleet state, Worker & Raft peer tables, machine lifecycle rates/latencies/call-offs, Raft & gRPC/HTTP health, Loki error rates & logs |
| [virtax-storage-pool.json](dashboards/virtax-storage-pool.json) | `virtax-storage-pool` | Shared pool capacity (sealed/held/free), per-worker stretch usage, local write-back disk usage, unpushed layer backlog, writes waiting on reserve/budget, cache evictions, chunk fetch/push throughput, latency & errors |
| [virtax-compute-pressure.json](dashboards/virtax-compute-pressure.json) | `virtax-compute-pressure` | Host PSI stalls (memory/IO/CPU), swap I/O, Virtax memory model & overcommit (`memory_given` vs `memory_in_use` vs `memory_total`), put-away memory vs room, root disk %, CPU/load, live moves & hibernations |
| [virtax-ingress-edge.json](dashboards/virtax-ingress-edge.json) | `virtax-ingress-edge` | Host & gateway active/total connections and errors, HTTP forwarded request status classes & latency, authoritative DNS QPS & latency by RCODE/type, ACME certificate state & minimum days to expiry, public IP range utilization |

## Expected datasources

The dashboards reference three Grafana datasource UIDs:

- `prometheus` (Prometheus with OTLP metrics ingestion and Tempo exemplar linking)
- `loki` (Loki with `service_name` and `virtax_node_name` labels)
- `tempo` (Tempo for trace drill-down from exemplars and log `trace_id` derived fields)
