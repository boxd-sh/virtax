import type { Arrival, Machine } from "virtax";

/**
 * The machine once it is where it was asked to be: what a call with `{ wait: true }` answers when it got there. A
 * machine on its way from one phase to another refuses every call but a stop, so the next call is made on the machine
 * as it arrived. A wait that ended otherwise says why: what was asked was called off, or someone asked for something
 * else of the machine meanwhile.
 */
export function arrived<M extends Machine = Machine>(arrival: Arrival): M {
  if ("arrived" in arrival) return arrival.arrived as M;
  if ("calledOff" in arrival) throw new Error(`the ${arrival.doing} of ${arrival.calledOff.id} was called off: ${arrival.why}`);
  throw new Error(`someone asked something else of ${arrival.overtaken.id} meanwhile`);
}
