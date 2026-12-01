import { failed, type Failure } from "@/kit/failure";
import { Button } from "@/ui/button";
import { Callout } from "@/ui/callout";
import { Problem } from "@/ui/problem";
import { Skeleton } from "@/ui/skeleton";
import { useEffect, useRef, useState } from "react";
import { api, asked } from "../console";
import { address, go, parse } from "../places";

type Face = { face: "start" } | { face: "leaving" } | { face: "back" } | { face: "no-provider" } | { face: "failed"; failure: Failure };

const goingKey = "virtax.going";

export function coming(): boolean {
  const query = new URLSearchParams(location.search);
  return query.has("state") && (query.has("code") || query.has("error"));
}

export function SignIn() {
  const [provider, setProvider] = useState<{ issuer: string } | Failure | undefined>(undefined);
  const [face, setFace] = useState<Face>(coming() ? { face: "back" } : { face: "start" });
  const finishing = useRef(false);

  useEffect(() => {
    document.title = "Sign in · virtax";
    void api.access.provider({}).then((answer) => {
      setProvider(answer as { issuer: string } | Failure);
      if (failed(answer) && answer.reason === "the configuration names no provider to sign in with") setFace((now) => (now.face === "start" ? { face: "no-provider" } : now));
    });
  }, []);

  useEffect(() => {
    if (face.face !== "back" || finishing.current) return;
    finishing.current = true;
    void asked.signedIn({ answer: location.href }).then((answer) => {
      if (failed(answer)) {
        history.replaceState(null, "", "/");
        setFace({ face: "failed", failure: answer });
        return;
      }
      const kept = sessionStorage.getItem(goingKey) ?? localStorage.getItem(goingKey);
      localStorage.removeItem(goingKey);
      const url = new URL(kept ?? "/machines", location.origin);
      history.replaceState(null, "", "/");
      go(parse(url.pathname, url.search));
      window.location.reload();
    });
  }, [face]);

  async function begin() {
    setFace({ face: "leaving" });
    const answer = await asked.signIn();
    if (failed(answer)) {
      setFace({ face: "no-provider" });
      return;
    }
    localStorage.setItem(goingKey, address(parse(location.pathname, location.search)));
    window.location.assign(answer.at);
  }

  const known = provider !== undefined && !failed(provider);

  return (
    <div className="flex min-h-full items-center justify-center bg-canvas px-l">
      <div className="flex w-full max-w-[400px] flex-col gap-xl">
        <div className="font-mono text-large font-strong text-text">virtax</div>
        <div className="flex flex-col gap-m rounded-xl border border-line bg-surface p-xl shadow-raised">
          {face.face === "start" || face.face === "leaving" ? (
            <>
              <h1 className="text-title font-strong">Sign in</h1>
              <p className="text-muted">
                {known
                  ? `Use the account your organisation signs in with, at ${(provider as { issuer: string }).issuer}. You will be sent to its sign-in page and then brought back here.`
                  : "Use the account your organisation signs in with. You will be sent to its sign-in page and then brought back here."}
              </p>
              <div>
                <Button emphasis="primary" does={begin} busy={face.face === "leaving" || provider === undefined}>
                  Sign in
                </Button>
              </div>
            </>
          ) : face.face === "back" ? (
            <>
              <h1 className="text-title font-strong">Signing you in</h1>
              <Skeleton shape="line" />
            </>
          ) : face.face === "no-provider" ? (
            <Callout tone="warning" title="Nobody can sign in yet">
              <p>
                This cluster's configuration does not name an OpenID Connect provider. Until it does, nobody can sign in, here or with vx, no API key can be made, and the cluster refuses every call.
              </p>
              <p className="mt-s">To fix this, whoever runs the cluster adds the provider to the shared part of every node's configuration, together with the cluster's client id at the provider and the address of this console.</p>
            </Callout>
          ) : (
            <>
              <h1 className="text-title font-strong">Sign-in failed</h1>
              <p className="text-muted">The sign-in could not be completed. It may have timed out, or the provider did not confirm who you are.</p>
              <Problem of={face.failure} />
              <div>
                <Button emphasis="primary" does={begin}>
                  Sign in again
                </Button>
              </div>
            </>
          )}
        </div>
      </div>
    </div>
  );
}
