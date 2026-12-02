import { control } from "./src/testing/control.js";
const c = await control({ address: "127.0.0.1", port: 7400 });
console.log("stand-in on 127.0.0.1:7400");
await new Promise(() => {});
