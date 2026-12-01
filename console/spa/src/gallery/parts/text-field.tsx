import { useState } from "react";
import { TextField } from "@/ui/text-field";

export const title = "TextField";

export default function TextFieldPart() {
  const [name, setName] = useState("");
  const [address, setAddress] = useState("10.0.0.7");
  const [wrong, setWrong] = useState("web 1");
  const [secret, setSecret] = useState("s3cr3t-value");
  const [note, setNote] = useState("");
  const [certificate, setCertificate] = useState("-----BEGIN CERTIFICATE-----\nMIIBszCCAVmgAwIBAgIUQ3Z0bW9yZXRo\naW5ncyBnbyBoZXJlMAoGCCqGSM49BAMC\n-----END CERTIFICATE-----");
  return (
    <div className="grid max-w-[880px] grid-cols-2 gap-xl">
      <TextField label="Name" holds={name} set={setName} example="web-1" hint="Lower-case letters, digits and dashes." />
      <TextField label="Address" holds={address} set={setAddress} mono hint="An IPv4 address on the network." />
      <TextField label="Name" holds={wrong} set={setWrong} problem="A name has no spaces" />
      <TextField label="Description" holds={note} set={setNote} optional example="What the machine is for" />
      <TextField label="Token" holds={secret} set={setSecret} hidden mono />
      <TextField label="Disabled" holds="cannot change" set={() => undefined} off />
      <div className="col-span-2">
        <TextField label="Certificate" holds={certificate} set={setCertificate} lines="many" mono hint="PEM, as many lines as it takes." />
      </div>
    </div>
  );
}
