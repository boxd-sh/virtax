import { useState } from "react";
import type { ApiKey, KeySecret } from "@/api/types/access";
import type { Described } from "@/api/types/model";
import { failed, type Failure } from "@/kit/failure";
import { Button } from "@/ui/button";
import { Callout } from "@/ui/callout";
import { CopyText } from "@/ui/copy";
import { Form } from "@/ui/form";
import { Section } from "@/ui/section";
import { SelectField } from "@/ui/select-field";
import { Sheet } from "@/ui/sheet";
import { TextField } from "@/ui/text-field";
import { api } from "../console";
import { nudge } from "../current";
import { Describing } from "../describe";
import { close } from "../places";

type Lasting = "never" | "30" | "90" | "365" | "day";

function endOf(day: string): Date | undefined {
  const parts = /^(\d{4})-(\d{2})-(\d{2})$/.exec(day.trim());
  if (!parts) return undefined;
  const [year, month, date] = [Number(parts[1]), Number(parts[2]), Number(parts[3])];
  const end = new Date(year, month - 1, date, 23, 59, 59, 999);
  return end.getMonth() === month - 1 && end.getDate() === date ? end : undefined;
}

function expiry(lasting: Lasting, day: string): Date | undefined {
  if (lasting === "never") return undefined;
  if (lasting === "day") return endOf(day);
  return new Date(Date.now() + Number(lasting) * 86_400_000);
}

export function NewKey() {
  const [lasting, setLasting] = useState<Lasting>("never");
  const [day, setDay] = useState("");
  const [described, setDescribed] = useState<Described>({});
  const [failure, setFailure] = useState<Failure | undefined>(undefined);
  const [made, setMade] = useState<{ key: ApiKey; secret: KeySecret } | undefined>(undefined);
  const ready: true | string = lasting === "day" && endOf(day) === undefined ? "Type the day the key stops working" : true;

  if (made) {
    return (
      <Sheet title="Your new key" breadth="narrow" close={close}>
        <div className="flex flex-col gap-l">
          <Callout tone="warning" title="Copy the secret now">
            This is the only time the secret is shown. The cluster does not store it, so it cannot be shown again, here or anywhere else. If you lose it, revoke this key and make a new one.
          </Callout>
          <CopyText value={made.secret} showing="secret" />
          <p className="text-muted">Give it to the program as its API key. Anyone with the secret can do everything you can, so store it as you would a password.</p>
          <div>
            <Button emphasis="primary" does={close}>
              Done
            </Button>
          </div>
        </div>
      </Sheet>
    );
  }

  return (
    <Sheet title="New API key" breadth="narrow" unsaved={lasting !== "never" || (described.name ?? "") !== ""} close={close}>
      <Form
        submit="Create key"
        ready={ready}
        failure={failure}
        cancel={close}
        does={async () => {
          const expires = expiry(lasting, day);
          const answer = await api.access.createKey({ expires: expires?.toISOString(), ...described });
          if (failed(answer)) {
            setFailure(answer);
            return;
          }
          setMade(answer);
          nudge();
        }}
      >
        <Section title="How long it works" says="A key with an expiry date stops working automatically on that day. You can revoke it at any time before then.">
          <div className="flex flex-col gap-l">
            <SelectField<Lasting>
              label="Expires"
              shape="menu"
              options={[
                { value: "never", label: "Never" },
                { value: "30", label: "In 30 days" },
                { value: "90", label: "In 90 days" },
                { value: "365", label: "In a year" },
                { value: "day", label: "On a day I choose" },
              ]}
              chosen={lasting}
              choose={(next) => setLasting(next ?? "never")}
            />
            {lasting === "day" && (
              <TextField label="Day" holds={day} set={setDay} example="2027-06-30" hint="Format: YYYY-MM-DD. The key stops working at the end of that day." mono />
            )}
          </div>
        </Section>
        <Describing described={described} set={setDescribed} />
      </Form>
    </Sheet>
  );
}
