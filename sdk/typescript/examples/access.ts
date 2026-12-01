import { connect, signIn } from "@virtax/sdk";

export async function program(): Promise<void> {
  const client = await connect({ endpoint: "api.virtax.example", apiKey: "the key's secret, from wherever the program keeps secrets" });
  console.log(await client.access.me());
}

export async function tool(): Promise<void> {
  const pairing = await signIn({ endpoint: "api.virtax.example" });
  console.log(`open ${pairing.at}, sign in, and approve the code ${pairing.code}`);
  const session = await pairing.session;

  const client = await connect({ endpoint: "api.virtax.example", session: session.token });
  const { key, secret } = await client.access.createKey({ name: "ci", labels: { team: "platform" }, tags: ["automation"] });
  console.log(key.id, secret);
  await client.access.revokeKey(key);
}
