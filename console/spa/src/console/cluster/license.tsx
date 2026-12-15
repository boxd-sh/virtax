import { useState } from "react";
import { failed, type Failure } from "@/kit/failure";
import {
  receiver,
  reasons,
  rejections,
  requestFor,
  termsSaid,
  type Held,
  type Licensed,
  type LicenseSeen,
  type LicenseState,
  type Rejection,
  type Reporting,
  type UsageReport,
} from "@/api/types/license";
import { act, acted } from "@/ui/action";
import type { Tone as BannerTone } from "@/ui/banner";
import { Button } from "@/ui/button";
import { ByteCount } from "@/ui/byte-count";
import { Callout } from "@/ui/callout";
import { CopyText } from "@/ui/copy";
import { Details } from "@/ui/details";
import { Moment } from "@/ui/moment";
import { tell } from "@/ui/notice";
import { PageHeading } from "@/ui/page-heading";
import { Problem } from "@/ui/problem";
import { Section } from "@/ui/section";
import { StatusMark, type Tone } from "@/ui/status";
import { TextField } from "@/ui/text-field";
import { api } from "../console";
import { useKept } from "../current";
import { counted } from "../words";

export function nag(seen: Licensed): { tone: BannerTone; says: string; leads: string } | undefined {
  if (seen.state === "none") return { tone: "ask", says: "This installation has no license key.", leads: "Get a free one." };
  if (seen.state === "expired") return { tone: "ask", says: "This installation's license has expired.", leads: "Get a new one." };
  if (seen.state === "rejected") return { tone: "ask", says: "This installation's license is not accepted by this version of virtax.", leads: "See why." };
  return undefined;
}

const marks: Record<LicenseState, { tone: Tone; label: string }> = {
  none: { tone: "resting", label: "none" },
  valid: { tone: "good", label: "valid" },
  "expiring-soon": { tone: "warning", label: "expiring soon" },
  grace: { tone: "warning", label: "expired, in grace" },
  expired: { tone: "bad", label: "expired" },
  rejected: { tone: "bad", label: "not accepted" },
};

type HeldSeen = LicenseSeen & Held;

function ReportDetails({ of }: { of: UsageReport | undefined }) {
  return (
    <Details<UsageReport>
      of={of}
      fields={{
        Format: (report) => report.format,
        "Cluster id": (report) => report.cluster,
        Release: (report) => report.release,
        Commit: (report) => report.commit,
        Sent: (report) => <Moment at={new Date(report.sent)} form="clock" />,
        License: (report) => report.license.state,
        Licensee: (report) => ("licensee" in report.license ? report.license.licensee : undefined),
        "License id": (report) => ("id" in report.license ? report.license.id : undefined),
        Features: (report) => ("features" in report.license ? report.license.features.join(", ") : undefined),
        "Control nodes": (report) => report.controls,
        Workers: (report) => report.workers,
        "Ingress nodes": (report) => report.ingress,
        Nodes: (report) => (
          <div className="flex flex-col">
            {report.nodes.map((node, at) => (
              <div key={at} className="flex gap-s">
                <span>{node.kind}</span>
                <span>{node.cpus === undefined ? "processors not said" : counted(node.cpus, "processor", "processors")}</span>
                {node.memory === undefined ? <span>memory not said</span> : <ByteCount of={node.memory} />}
              </div>
            ))}
          </div>
        ),
        "Worker processors": (report) => report.workerCpus,
        "Worker memory": (report) => <ByteCount of={report.workerMemory} />,
        Machines: (report) => report.machines,
        "Machine processors": (report) => report.machineCpus,
        "Machine memory": (report) => <ByteCount of={report.machineMemory} />,
        Disks: (report) => report.disks,
        Networks: (report) => report.networks,
        Points: (report) => report.points,
      }}
    />
  );
}

function notTaken(failure: Failure | undefined): Rejection | undefined {
  if (failure === undefined || failure.failure !== "invalid" || failure.reason !== "the text is not a license this cluster takes") return undefined;
  const why = failure.why;
  return typeof why === "string" && why in rejections ? (why as Rejection) : undefined;
}

export function License() {
  const stands = useKept(() => api.license.get({}), [], []);
  const reporting = useKept(() => api.usageReports.get({}), [], []);
  const seen: LicenseSeen | undefined = stands.state === "ready" ? stands.value : undefined;
  const held: HeldSeen | undefined = seen && "license" in seen ? seen : undefined;
  const [typed, setTyped] = useState("");
  const [failure, setFailure] = useState<Failure | undefined>(undefined);
  const why = notTaken(failure);
  const refused: string | undefined = why === undefined ? undefined : rejections[why];
  const shown: Reporting | undefined = reporting.state === "ready" ? reporting.value : undefined;

  async function install(): Promise<void> {
    const answer = await api.license.install({ text: typed.trim() });
    if (failed(answer)) {
      setFailure(answer as Failure);
      return;
    }
    setTyped("");
    setFailure(undefined);
    acted();
    tell({ tone: "done", says: "license" in answer ? `Installed the license of ${answer.license.licensee}` : "Installed the license" });
  }

  return (
    <div className="flex flex-col">
      <PageHeading
        title="License"
        says="A license is free and limits nothing. It says who runs this installation, and can add features."
        actions={<Button does={() => void window.open(requestFor(seen?.cluster), "_blank", "noopener,noreferrer")}>Request a license</Button>}
      />
      <Section title="This installation" says="A license can be made for one cluster alone. Give boxd this id when you ask for one.">
        <div className="flex flex-col gap-l">
          {stands.state === "failed" && <Problem of={stands.failure} />}
          <Details<LicenseSeen>
            of={seen}
            fields={{
              "Cluster id": (one) => (one.cluster ? <CopyText value={one.cluster} /> : undefined),
              License: (one) => <StatusMark tone={marks[one.state].tone} label={marks[one.state].label} />,
            }}
          />
          {seen?.state === "none" && (
            <Callout tone="note" title="No license installed">
              Everything works without one. Request a free license from boxd, then install it below.
            </Callout>
          )}
          {seen?.state === "rejected" && (
            <Callout tone="problem" title="The installed license is not accepted">
              {rejections[seen.why]}
            </Callout>
          )}
          {seen?.state === "expired" && (
            <Callout tone="warning" title="The license has expired">
              Everything works as before. Request a new license from boxd, then install it below.
            </Callout>
          )}
        </div>
      </Section>
      {held && (
        <Section
          title="Installed license"
          actions={
            <Button
              emphasis="danger"
              size="small"
              does={() =>
                act({
                  label: "Remove license",
                  emphasis: "danger",
                  does: () => api.license.remove({}),
                  asks: {
                    title: "Remove this installation's license?",
                    says: "The cluster runs as before. Usage reports that the license let you turn off are sent again.",
                    confirm: "Remove license",
                  },
                  done: "Removed the license",
                })
              }
            >
              Remove license
            </Button>
          }
        >
          <Details<HeldSeen>
            of={held}
            fields={{
              Licensee: (one) => one.license.licensee,
              "License id": (one) => <CopyText value={one.license.id} />,
              Terms: (one) => (one.license.terms ? termsSaid[one.license.terms] : undefined),
              Features: (one) => (one.license.features.length > 0 ? one.license.features.join(", ") : "none"),
              Issued: (one) => <Moment at={new Date(one.license.issued)} form="date" />,
              Expires: (one) => <Moment at={new Date(one.license.expires)} form="date" />,
              "Days of grace": (one) => one.license.grace,
              "Bound to": (one) => (one.license.cluster ? "this cluster" : "any cluster"),
            }}
          />
        </Section>
      )}
      {seen?.state === "rejected" && (
        <Section title="Installed license">
          <div>
            <Button
              emphasis="danger"
              does={() =>
                act({
                  label: "Remove license",
                  emphasis: "danger",
                  does: () => api.license.remove({}),
                  asks: { title: "Remove this installation's license?", says: "The cluster runs as before, with no license.", confirm: "Remove license" },
                  done: "Removed the license",
                })
              }
            >
              Remove license
            </Button>
          </div>
        </Section>
      )}
      <Section title="Install a license" says="Paste the license boxd sent you. It takes the place of the one installed.">
        <div className="flex max-w-[640px] flex-col gap-m">
          {failure && !refused && <Problem of={failure} />}
          <TextField
            label="License"
            holds={typed}
            set={(next) => {
              setTyped(next);
              setFailure(undefined);
            }}
            hint="One line that begins with virtax-lic1_."
            problem={refused}
            example="virtax-lic1_…"
            mono
            hidden
            submit={install}
          />
          <div>
            <Button emphasis="primary" does={install} off={typed === "" && "Paste a license first"}>
              Install license
            </Button>
          </div>
        </div>
      </Section>
      <Section title="Usage reports" says="Once an hour this cluster sends boxd a small report of counts and sizes. It never holds a name or an address.">
        <div className="flex flex-col gap-l">
          {reporting.state === "failed" && <Problem of={reporting.failure} />}
          <Details<Reporting>
            of={shown}
            fields={{
              Reports: (one) => <StatusMark tone={one.sent ? "good" : "resting"} label={one.sent ? "sent" : "not sent"} />,
              Why: (one) => reasons[one.because],
              "Last sent": (one) => <Moment at={one.last === undefined ? undefined : new Date(one.last)} form="ago" />,
              "Sent to": () => receiver,
            }}
          />
          {shown?.because === "not-turned-off" && (
            <Callout tone="note" title="Turning reports off">
              Set usage_reports = false in the cluster file. It holds while a license with the usage-reports-opt-out feature is installed.
            </Callout>
          )}
          {(shown === undefined || shown.next) && (
            <Section level="part" title={shown !== undefined && !shown.sent ? "The report, if reports were on" : "The next report"} says="Exactly what would be sent now, field for field.">
              <ReportDetails of={shown?.next} />
            </Section>
          )}
        </div>
      </Section>
    </div>
  );
}
