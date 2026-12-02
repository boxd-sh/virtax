use std::sync::Arc;
use std::time::{Duration, SystemTime};

use tonic::{Code, Request, Response, Status};
use virtax_cluster::proto::{
    ApiKey, ApprovePairing, BeginSignIn, CreateKey, Pair, Person, RevokeKey, Revoked,
    SignInAttempt, SignOut, SignedOut, StartSession, Started, TakePairing, TakeSignIn, UpdateKey,
    WaitingPairing, change::Change,
};
use virtax_control_api::access::access_server::Access as Service;
use virtax_control_api::access::{
    ApproveAnswer, ApproveRequest, BeginAnswer, BeginRequest, CreateKeyAnswer, CreateKeyRequest,
    FinishRequest, GetKeyRequest, ListKeysAnswer, ListKeysRequest, MeAnswer, MeRequest,
    NeedsPerson, NoProvider, NoSuchKey, NoSuchPairing, PairAnswer, PairRequest, PairedRequest,
    PairingAnswer, PairingRequest, ProviderAnswer, ProviderRequest, RevokeKeyAnswer,
    RevokeKeyRequest, Session, SignOutAnswer, SignOutRequest, UpdateKeyRequest, me_answer,
};

use crate::api::{Api, Kind, new_id, now, random_hex};
use crate::failure;
use crate::gate::{self, Caller, With};
use crate::things::matches;

const PAIRING_LASTS: Duration = Duration::from_secs(600);

pub fn needs_person() -> Status {
    failure::failure(
        Code::PermissionDenied,
        "only a person who is signed in can do this, not an API key",
        "virtax.control.access.NeedsPerson",
        &NeedsPerson {},
    )
}

fn no_provider() -> Status {
    failure::failure(
        Code::Unavailable,
        "the configuration names no provider to sign in with",
        "virtax.control.access.NoProvider",
        &NoProvider {},
    )
}

fn no_such_pairing() -> Status {
    failure::failure(
        Code::NotFound,
        "no program is waiting with this code; it may have taken too long",
        "virtax.control.access.NoSuchPairing",
        &NoSuchPairing {},
    )
}

fn no_such_key(key: &str) -> Status {
    failure::failure(
        Code::NotFound,
        "no such API key",
        "virtax.control.access.NoSuchKey",
        &NoSuchKey {
            key: key.to_owned(),
        },
    )
}

fn secret(kind: &str) -> String {
    format!("{kind}_{}", random_hex(32))
}

fn person_caller(caller: &Caller) -> Result<&str, Status> {
    match caller.with {
        With::Session(_) => Ok(&caller.person),
        With::Key(_) => Err(needs_person()),
    }
}

fn person_of(api: &Api, id: &str) -> Person {
    api.state()
        .sessions
        .iter()
        .rev()
        .filter_map(|session| session.person.as_ref())
        .find(|person| person.id == id)
        .cloned()
        .unwrap_or_else(|| Person {
            id: id.to_owned(),
            email: String::new(),
            name: None,
        })
}

impl Api {
    pub async fn sign_in(&self, person: Person) -> Result<Session, Status> {
        let token = secret("vxs");
        let lasts = Duration::from_secs(self.cluster.common().sessions_last.0);
        let until = prost_types::Timestamp::from(SystemTime::now() + lasts);
        let started: Started = self
            .propose(Change::StartSession(StartSession {
                person: Some(person),
                hash: gate::hash(&token),
                until: Some(until),
            }))
            .await?;
        Ok(Session {
            token,
            person: started.person,
            until: started.until,
        })
    }

    fn key(&self, person: &str, id: &str) -> Result<ApiKey, Status> {
        self.state()
            .keys
            .iter()
            .cloned()
            .filter_map(|kept| kept.key)
            .find(|key| key.id == id && key.of == person)
            .ok_or_else(|| no_such_key(id))
    }
}

#[tonic::async_trait]
impl Service for Api {
    async fn provider(
        &self,
        _request: Request<ProviderRequest>,
    ) -> Result<Response<ProviderAnswer>, Status> {
        self.cluster
            .common()
            .sign_in
            .as_ref()
            .map(|provider| {
                Response::new(ProviderAnswer {
                    issuer: provider.issuer.clone(),
                })
            })
            .ok_or_else(no_provider)
    }

    async fn begin(
        &self,
        _request: Request<BeginRequest>,
    ) -> Result<Response<BeginAnswer>, Status> {
        let provider = self
            .cluster
            .common()
            .sign_in
            .clone()
            .ok_or_else(no_provider)?;
        let (attempt, at, nonce) = self.signing.begin(&provider).await?;
        let _: SignInAttempt = self
            .propose(Change::BeginSignIn(BeginSignIn {
                attempt: Some(SignInAttempt {
                    id: attempt.clone(),
                    nonce,
                    until: Some(prost_types::Timestamp::from(
                        SystemTime::now() + crate::signing::ATTEMPT_LASTS,
                    )),
                }),
                made: Some(now()),
            }))
            .await?;
        Ok(Response::new(BeginAnswer { attempt, at }))
    }

    async fn finish(&self, request: Request<FinishRequest>) -> Result<Response<Session>, Status> {
        let provider = self
            .cluster
            .common()
            .sign_in
            .clone()
            .ok_or_else(no_provider)?;
        let request = request.into_inner();
        let taken: SignInAttempt = self
            .propose(Change::TakeSignIn(TakeSignIn {
                attempt: request.attempt.clone(),
                made: Some(now()),
            }))
            .await
            .map_err(|status| match status.code() {
                Code::NotFound => crate::signing::no_such_attempt(),
                _ => status,
            })?;
        let person = self
            .signing
            .finish(&provider, &request.attempt, &taken.nonce, &request.answer)
            .await?;
        self.sign_in(person).await.map(Response::new)
    }

    async fn pair(&self, request: Request<PairRequest>) -> Result<Response<PairAnswer>, Status> {
        let provider = self.cluster.common().sign_in.clone();
        let console = provider.ok_or_else(no_provider)?.console;
        let what = request.into_inner().what;
        let since = SystemTime::now();
        let mut tries = 0;
        loop {
            tries += 1;
            let pairing = new_id(Kind::Pairing);
            let code = random_hex(4).to_uppercase();
            let paired: Result<WaitingPairing, Status> = self
                .propose(Change::Pair(Pair {
                    pairing: Some(WaitingPairing {
                        id: pairing.clone(),
                        code: code.clone(),
                        what: what.clone(),
                        since: Some(prost_types::Timestamp::from(since)),
                        until: Some(prost_types::Timestamp::from(since + PAIRING_LASTS)),
                        approved: None,
                    }),
                    made: Some(now()),
                }))
                .await;
            match paired {
                Ok(_) => {
                    let at = format!("{}/approve?code={code}", console.trim_end_matches('/'));
                    return Ok(Response::new(PairAnswer { pairing, code, at }));
                }
                Err(status) if status.code() == Code::InvalidArgument && tries < 3 => {}
                Err(status) => return Err(status),
            }
        }
    }

    async fn pairing(
        &self,
        request: Request<PairingRequest>,
    ) -> Result<Response<PairingAnswer>, Status> {
        person_caller(&gate::of(&request)?)?;
        let code = request.into_inner().code;
        let now = prost_types::Timestamp::from(SystemTime::now());
        let pairing = self
            .state()
            .pairings
            .iter()
            .find(|pairing| {
                pairing.code == code
                    && pairing.approved.is_none()
                    && pairing.until.as_ref().is_some_and(|until| {
                        (until.seconds, until.nanos) > (now.seconds, now.nanos)
                    })
            })
            .cloned()
            .ok_or_else(no_such_pairing)?;
        Ok(Response::new(PairingAnswer {
            what: pairing.what,
            since: pairing.since,
        }))
    }

    async fn approve(
        &self,
        request: Request<ApproveRequest>,
    ) -> Result<Response<ApproveAnswer>, Status> {
        let caller = gate::of(&request)?;
        let person = person_caller(&caller)?.to_owned();
        let code = request.into_inner().code;
        let token = secret("vxs");
        let lasts = Duration::from_secs(self.cluster.common().sessions_last.0);
        let _: Started = self
            .propose(Change::ApprovePairing(ApprovePairing {
                code,
                session: Some(StartSession {
                    person: Some(person_of(self, &person)),
                    hash: gate::hash(&token),
                    until: Some(prost_types::Timestamp::from(SystemTime::now() + lasts)),
                }),
                token: self.seal(token.as_bytes())?,
                made: Some(now()),
            }))
            .await
            .map_err(|status| match status.code() {
                Code::NotFound => no_such_pairing(),
                _ => status,
            })?;
        Ok(Response::new(ApproveAnswer { approved: person }))
    }

    async fn paired(&self, request: Request<PairedRequest>) -> Result<Response<Session>, Status> {
        let id = request.into_inner().pairing;
        let repository = Arc::clone(self.cluster.repository());
        let approved = tokio::time::timeout(PAIRING_LASTS, async {
            repository
                .until(
                    |state| match state.pairings.iter().find(|pairing| pairing.id == id) {
                        None => Some(false),
                        Some(pairing) if pairing.approved.is_some() => Some(true),
                        Some(_) => None,
                    },
                )
                .await
        })
        .await
        .ok()
        .flatten()
        .unwrap_or(false);
        if !approved {
            return Err(no_such_pairing());
        }
        let taken: WaitingPairing = self
            .propose(Change::TakePairing(TakePairing {
                pairing: id,
                made: Some(now()),
            }))
            .await
            .map_err(|status| match status.code() {
                Code::NotFound => no_such_pairing(),
                _ => status,
            })?;
        let approved = taken.approved.ok_or_else(no_such_pairing)?;
        let token = String::from_utf8(self.open(&approved.token)?)
            .map_err(|_| Status::internal("the pairing's session cannot be read"))?;
        Ok(Response::new(Session {
            token,
            person: approved.person,
            until: approved.until,
        }))
    }

    async fn me(&self, request: Request<MeRequest>) -> Result<Response<MeAnswer>, Status> {
        let caller = gate::of(&request)?;
        Ok(Response::new(MeAnswer {
            person: Some(person_of(self, &caller.person)),
            with: Some(match caller.with {
                With::Session(_) => me_answer::With::Session(true),
                With::Key(key) => me_answer::With::Key(key),
            }),
        }))
    }

    async fn sign_out(
        &self,
        request: Request<SignOutRequest>,
    ) -> Result<Response<SignOutAnswer>, Status> {
        let caller = gate::of(&request)?;
        let With::Session(hash) = caller.with else {
            return Err(needs_person());
        };
        let signed_out: SignedOut = self
            .propose(Change::SignOut(SignOut {
                person: caller.person,
                hash,
            }))
            .await?;
        Ok(Response::new(SignOutAnswer {
            signed_out: signed_out.signed_out,
        }))
    }

    async fn create_key(
        &self,
        request: Request<CreateKeyRequest>,
    ) -> Result<Response<CreateKeyAnswer>, Status> {
        let caller = gate::of(&request)?;
        let person = person_caller(&caller)?.to_owned();
        let request = request.into_inner();
        let secret = secret("vxk");
        let key: ApiKey = self
            .propose(Change::CreateKey(CreateKey {
                id: new_id(Kind::Key),
                of: person,
                made: Some(now()),
                expires: request.expires,
                described: request.described,
                hash: gate::hash(&secret),
            }))
            .await?;
        Ok(Response::new(CreateKeyAnswer {
            key: Some(key),
            secret,
        }))
    }

    async fn get_key(&self, request: Request<GetKeyRequest>) -> Result<Response<ApiKey>, Status> {
        let caller = gate::of(&request)?;
        self.key(&caller.person, &request.into_inner().key)
            .map(Response::new)
    }

    async fn list_keys(
        &self,
        request: Request<ListKeysRequest>,
    ) -> Result<Response<ListKeysAnswer>, Status> {
        let caller = gate::of(&request)?;
        let matching = request.into_inner().matching;
        let keys = self
            .state()
            .keys
            .iter()
            .cloned()
            .filter_map(|kept| kept.key)
            .filter(|key| key.of == caller.person)
            .filter(|key| matches(key, matching.as_ref()))
            .collect();
        Ok(Response::new(ListKeysAnswer { keys }))
    }

    async fn update_key(
        &self,
        request: Request<UpdateKeyRequest>,
    ) -> Result<Response<ApiKey>, Status> {
        let caller = gate::of(&request)?;
        let person = person_caller(&caller)?.to_owned();
        let request = request.into_inner();
        self.propose(Change::UpdateKey(UpdateKey {
            key: request.key,
            of: person,
            described: request.described,
        }))
        .await
        .map(Response::new)
    }

    async fn revoke_key(
        &self,
        request: Request<RevokeKeyRequest>,
    ) -> Result<Response<RevokeKeyAnswer>, Status> {
        let caller = gate::of(&request)?;
        let person = person_caller(&caller)?.to_owned();
        let revoked: Revoked = self
            .propose(Change::RevokeKey(RevokeKey {
                key: request.into_inner().key,
                of: person,
            }))
            .await?;
        Ok(Response::new(RevokeKeyAnswer {
            revoked: revoked.revoked,
        }))
    }
}
