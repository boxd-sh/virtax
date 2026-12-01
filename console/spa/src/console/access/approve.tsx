import { useEffect, useRef, useState } from "react";
import type { PersonId } from "@/api/types/access";
import { failed, type Failure } from "@/kit/failure";
import { act } from "@/ui/action";
import { Button } from "@/ui/button";
import { Callout } from "@/ui/callout";
import { Details } from "@/ui/details";
import type { Loading } from "@/ui/loading";
import { Moment } from "@/ui/moment";
import { PageHeading } from "@/ui/page-heading";
import { Problem } from "@/ui/problem";
import { Awaits } from "@/ui/gives-way";
import { Skeleton } from "@/ui/skeleton";
import { TextField } from "@/ui/text-field";
import { api } from "../console";
import { useKept } from "../current";
import type { Place } from "../places";

type Waiting = { what?: string; since: Date };

const again = "Check the code against the one the program shows. Codes are only valid for a short time; if this one has expired, start the sign-in again from the program.";

export function Approve({ place }: { place: Extract<Place, { at: "approve" }> }) {
  const [code, setCode] = useState(place.code ?? "");
  const [answered, setAnswered] = useState<{ approved: PersonId } | Failure | undefined>(undefined);
  const [waiting, setWaiting] = useState<Loading<Waiting> | undefined>(undefined);
  const me = useKept(() => api.access.me({}), [], []);
  const first = useRef(true);
  const who = me.state === "ready" ? `${me.value.person.name ?? me.value.person.email}` : "you";

  useEffect(() => {
    if (code === "") {
      setWaiting(undefined);
      return;
    }
    let gone = false;
    setWaiting({ state: "waiting" });
    const timer = setTimeout(
      () => {
        first.current = false;
        void api.access.pairing({ code }).then((answer) => {
          if (gone) return;
          setWaiting(failed(answer) ? { state: "failed", failure: answer } : { state: "ready", value: { what: answer.what, since: new Date(answer.since) } });
        });
      },
      first.current ? 0 : 500,
    );
    return () => {
      gone = true;
      clearTimeout(timer);
    };
  }, [code]);

  return (
    <div className="flex max-w-form flex-col">
      <PageHeading
        title="Approve a program"
        says="Programs that cannot open a browser, such as vx on another computer, sign in by showing a code and the address of this page. Type that code here to sign the program in as you."
      />
      <div className="flex flex-col gap-l">
        <Awaits loading={me} waiting={<Skeleton shape="line" />} failed={() => <p className="text-body text-text">{`You are signed in as ${who}. The program will be signed in as ${who} as well.`}</p>}>
          {() => <p className="text-body text-text">{`You are signed in as ${who}. The program will be signed in as ${who} as well.`}</p>}
        </Awaits>
        <TextField
          label="Code"
          holds={code}
          set={(typed) => {
            setCode(typed);
            setAnswered(undefined);
          }}
          example="ABCD-EFGH"
          hint="The code shown by the program. It is only valid for a short time."
          mono
        />
        {waiting?.state === "waiting" && <Skeleton shape="line" />}
        {waiting?.state === "ready" && !answered && (
          <Callout tone="note" title="A program is waiting for this code">
            <div className="flex flex-col gap-s">
              <Details<Waiting>
                of={waiting.value}
                fields={{
                  "What is asking": (one) => one.what ?? "The program did not identify itself",
                  "Waiting since": (one) => <Moment at={one.since} form="ago" />,
                }}
              />
              <p>Only approve this if you started the program yourself just now.</p>
            </div>
          </Callout>
        )}
        {waiting?.state === "failed" && !answered && (
          <Callout tone="problem" title="No program is waiting for this code">
            <div className="flex flex-col gap-s">
              <Problem of={waiting.failure} />
              <p>{again}</p>
            </div>
          </Callout>
        )}
        <div>
          <Button
            emphasis="primary"
            off={code === "" ? "Type the code first" : waiting?.state !== "ready" && "No program is waiting for this code"}
            does={() =>
              act({
                label: "Approve",
                does: async () => {
                  const answer = await api.access.approve({ code });
                  setAnswered(answer);
                  return answer;
                },
                asks: {
                  title: waiting?.state === "ready" && waiting.value.what ? `Sign in ${waiting.value.what}?` : `Sign in the program showing ${code}?`,
                  says: `Only approve a code shown by a program you started yourself. The program will be able to do everything ${who} can until its session ends, and its session cannot be ended from the console.`,
                  confirm: "Approve",
                },
                done: `Approved the program showing ${code}`,
              })
            }
          >
            Approve
          </Button>
        </div>
        {answered && !failed(answered) && (
          <Callout tone="note" title="Approved">
            {`The program showing ${code} is now signed in as ${who}. You can return to it and close this page.`}
          </Callout>
        )}
        {answered && failed(answered) && (
          <Callout tone="problem" title="That code was not accepted">
            <div className="flex flex-col gap-s">
              <Problem of={answered} />
              <p>{again}</p>
            </div>
          </Callout>
        )}
      </div>
    </div>
  );
}
