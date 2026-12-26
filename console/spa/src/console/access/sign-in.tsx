import { failed, type Failure } from "@/kit/failure";
import { Button } from "@/ui/button";
import { Callout } from "@/ui/callout";
import { Problem } from "@/ui/problem";
import { Logo } from "@/ui/logo";
import { useEffect, useRef, useState } from "react";
import { api, asked } from "../console";
import { address, go, parse } from "../places";

type Face = { face: "start" } | { face: "leaving" } | { face: "back" } | { face: "no-provider" } | { face: "failed"; failure: Failure };

const goingKey = "virtax.going";

const noProvider = "the configuration names no provider to sign in with";

function isNoProvider(answer: Failure): boolean {
  return answer.reason === noProvider;
}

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
      if (failed(answer) && isNoProvider(answer)) setFace((now) => (now.face === "start" ? { face: "no-provider" } : now));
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
      setFace(isNoProvider(answer) ? { face: "no-provider" } : { face: "failed", failure: answer });
      return;
    }
    localStorage.setItem(goingKey, address(parse(location.pathname, location.search)));
    window.location.assign(answer.at);
  }

  return (
    <main className="flex min-h-full items-center justify-center bg-canvas px-l">
      <div className="flex w-full max-w-[400px] flex-col items-center gap-xl text-center">
        <Logo form="alone" />
        {face.face === "start" || face.face === "leaving" ? (
          <Button emphasis="primary" does={begin} busy={face.face === "leaving" || provider === undefined}>
            Sign in
          </Button>
        ) : face.face === "back" ? (
          <Button emphasis="primary" does={() => undefined} busy>
            Signing you in
          </Button>
        ) : face.face === "no-provider" ? (
          <div className="w-full text-left">
            <Callout tone="warning" title="Nobody can sign in yet">
              <p>No sign-in provider is configured, so nobody can sign in. Whoever runs the cluster adds one to its configuration.</p>
            </Callout>
          </div>
        ) : (
          <div className="flex w-full flex-col items-center gap-m">
            <h1 className="text-title font-strong">Sign-in failed</h1>
            <p className="text-muted">The sign-in could not be completed. It may have timed out, or the provider did not confirm who you are.</p>
            <div className="w-full text-left">
              <Problem of={face.failure} />
            </div>
            <Button emphasis="primary" does={begin}>
              Sign in again
            </Button>
          </div>
        )}
      </div>
    </main>
  );
}
