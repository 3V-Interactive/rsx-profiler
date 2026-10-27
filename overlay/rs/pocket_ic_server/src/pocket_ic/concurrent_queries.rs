// Copyright (c) 2026 Neutrinomic.
// Portions derived from the Internet Computer PocketIC server,
// Copyright © 2021 DFINITY Foundation.
// SPDX-License-Identifier: Apache-2.0

use super::*;
use ic_interfaces::execution_environment::QueryExecutionInput;
use ic_types::UserId;
use std::sync::Weak;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, TryAcquireError};

/// Published routing and delegation metadata for the optional concurrent query path.
/// Native state and query-service handles are acquired only for an admitted request;
/// the IC query scheduler chooses its certified state when execution starts.
#[derive(Clone)]
pub struct ConcurrentQueryContext {
    subnets: BTreeMap<SubnetId, Weak<StateMachine>>,
    routing_table: RoutingTable,
    delegations: BTreeMap<SubnetId, CertificateDelegation>,
    nns_subnet_id: Option<SubnetId>,
    malicious_flags: MaliciousFlags,
    admission: SharedAdmission,
}

// Match the replica HTTP router's independent per-endpoint limits, shared
// across canisters and requests to this PocketIC subnet (one emulated node).
// The typed PocketIC API has its own pool because it is not an IC HTTP route.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum ReadEndpoint {
    TypedQuery,
    QueryV2,
    QueryV3,
    SubnetQueryV3,
    CanisterReadStateV2,
    CanisterReadStateV3,
    SubnetReadStateV2,
    SubnetReadStateV3,
}

type SharedAdmission = Arc<Mutex<BTreeMap<(SubnetId, ReadEndpoint), Arc<Semaphore>>>>;

impl ReadEndpoint {
    fn limit(self) -> usize {
        let config = http_handler::Config::default();
        match self {
            Self::TypedQuery | Self::QueryV2 | Self::QueryV3 | Self::SubnetQueryV3 => {
                config.max_query_concurrent_requests
            }
            Self::CanisterReadStateV2
            | Self::CanisterReadStateV3
            | Self::SubnetReadStateV2
            | Self::SubnetReadStateV3 => config.max_read_state_concurrent_requests,
        }
    }
}

impl ConcurrentQueryContext {
    fn shared_admission(previous: Option<&Self>) -> SharedAdmission {
        previous
            .map(|context| context.admission.clone())
            .unwrap_or_default()
    }

    fn try_admit(
        &self,
        subnet_id: SubnetId,
        endpoint: ReadEndpoint,
    ) -> Result<OwnedSemaphorePermit, TryAcquireError> {
        let semaphore = self
            .admission
            .lock()
            .unwrap()
            .entry((subnet_id, endpoint))
            .or_insert_with(|| Arc::new(Semaphore::new(endpoint.limit())))
            .clone();
        // The replica's outer load_shed layer rejects immediately when its
        // GlobalConcurrencyLimit is full; do not queue on the semaphore.
        semaphore.try_acquire_owned()
    }

    fn admit(
        &self,
        subnet_id: SubnetId,
        endpoint: ReadEndpoint,
        future: ConcurrentQueryFuture,
    ) -> ConcurrentQueryFuture {
        match self.try_admit(subnet_id, endpoint) {
            Ok(permit) => Box::pin(async move {
                let _permit = permit;
                future.await
            }),
            Err(_) => overloaded_response(endpoint),
        }
    }

    fn subnet(&self, subnet_id: SubnetId) -> Result<Arc<StateMachine>, String> {
        self.subnets
            .get(&subnet_id)
            .and_then(Weak::upgrade)
            .ok_or_else(|| format!("Subnet with ID {subnet_id} not found"))
    }

    fn canister_subnet(&self, canister_id: CanisterId) -> Result<Arc<StateMachine>, String> {
        // PocketIC also accepts a subnet principal as an effective canister ID.
        self.subnet(SubnetId::from(canister_id.get())).or_else(|_| {
            self.routing_table
                .lookup_entry(canister_id)
                .ok_or_else(|| format!("Canister {canister_id} does not belong to any subnet."))
                .and_then(|(_, subnet_id)| self.subnet(subnet_id))
        })
    }

    fn delegation(&self, subnet_id: SubnetId) -> Option<CertificateDelegation> {
        self.delegations.get(&subnet_id).cloned()
    }
}

impl PocketIc {
    /// Enables writer-owned certification after each round. Call while the
    /// serialized writer owns the instance, including after topology changes.
    pub(crate) fn enable_concurrent_queries(&self) {
        for subnet in self.subnets.get_all() {
            subnet.state_machine.enable_concurrent_queries();
        }
    }

    /// Refresh under writer ownership: producing a delegation
    /// certifies the NNS state, so readers must use these cached certificates.
    pub(crate) fn concurrent_query_context(
        &self,
        previous: Option<&ConcurrentQueryContext>,
    ) -> ConcurrentQueryContext {
        let subnets = self.subnets.get_all();
        let delegations = subnets
            .iter()
            .filter_map(|subnet| {
                let id = subnet.get_subnet_id();
                self.get_nns_delegation_for_subnet(id)
                    .map(|delegation| (id, delegation))
            })
            .collect();
        ConcurrentQueryContext {
            subnets: subnets
                .iter()
                .map(|subnet| {
                    (
                        subnet.get_subnet_id(),
                        Arc::downgrade(&subnet.state_machine),
                    )
                })
                .collect(),
            routing_table: self.subnets.routing_table.clone(),
            delegations,
            nns_subnet_id: self.nns_subnet().map(|subnet| subnet.get_subnet_id()),
            malicious_flags: self.malicious_flags.clone(),
            admission: ConcurrentQueryContext::shared_admission(previous),
        }
    }
}

pub(super) fn query(
    request: &Query,
    context: &ConcurrentQueryContext,
) -> Option<ConcurrentQueryFuture> {
    // Management queries retain the legacy routing path, which may create
    // a subnet for provisional calls or decode a management argument.
    if request.0.canister_id == CanisterId::ic_00() {
        return None;
    }
    let subnet = match request.0.effective_principal {
        EffectivePrincipal::SubnetId(id) => context.subnet(id),
        EffectivePrincipal::CanisterId(id) => context.canister_subnet(id),
        EffectivePrincipal::None => context.canister_subnet(request.0.canister_id),
    };
    let subnet = match subnet {
        Ok(subnet) => subnet,
        Err(error) => {
            return Some(Box::pin(async move {
                OpOut::Error(PocketIcError::BadIngressMessage(error))
            }));
        }
    };
    let delegation = context
        .delegation(subnet.get_subnet_id())
        .map(|delegation| {
            (
                delegation,
                CertificateDelegationMetadata {
                    format: CertificateDelegationFormat::Flat,
                },
            )
        });
    let input = QueryExecutionInput {
        query: ic_types::messages::Query {
            source: ic_types::messages::QuerySource::User {
                user_id: UserId::from(request.0.sender),
                ingress_expiry: 0,
                nonce: None,
                sender_info: request.0.sender_info.clone(),
            },
            receiver: request.0.canister_id,
            method_name: request.0.method.clone(),
            method_payload: request.0.payload.clone(),
        },
        certificate_delegation_with_metadata: delegation,
    };
    let service = subnet.query_handler.lock().unwrap().clone();
    let subnet_id = subnet.get_subnet_id();
    Some(context.admit(
        subnet_id,
        ReadEndpoint::TypedQuery,
        Box::pin(async move {
            let result = service.oneshot(input).await.unwrap();
            // Keep the owning state machine alive through native execution.
            drop(subnet);
            match result {
                Ok((Ok(result), _)) => {
                    OpOut::CanisterResult(wasm_result_to_canister_result(result, false))
                }
                Ok((Err(error), _)) => {
                    OpOut::CanisterResult(Err(user_error_to_reject_response(error, false)))
                }
                Err(_) => unreachable!(),
            }
        }),
    ))
}

pub(super) fn query_request(
    request: &QueryRequest,
    context: &ConcurrentQueryContext,
) -> Option<ConcurrentQueryFuture> {
    let subnet = match request.version {
        query::Version::SubnetV3 => context
            .subnet(SubnetId::from(request.effective_principal_id))
            .map_err(PocketIcError::SubnetRequestRoutingError),
        _ => context
            .canister_subnet(CanisterId::unchecked_from_principal(
                request.effective_principal_id,
            ))
            .map_err(PocketIcError::CanisterRequestRoutingError),
    };
    Some(match subnet {
        Ok(subnet) => {
            let delegation = context.delegation(subnet.get_subnet_id());
            let endpoint = match request.version {
                query::Version::V2 => ReadEndpoint::QueryV2,
                query::Version::V3 => ReadEndpoint::QueryV3,
                query::Version::SubnetV3 => ReadEndpoint::SubnetQueryV3,
            };
            let subnet_id = subnet.get_subnet_id();
            context.admit(
                subnet_id,
                endpoint,
                request.execute_on_subnet(subnet, delegation, context.malicious_flags.clone()),
            )
        }
        Err(error) => Box::pin(async move { OpOut::Error(error) }),
    })
}

pub(super) fn canister_read_state_request(
    request: &CanisterReadStateRequest,
    context: &ConcurrentQueryContext,
) -> Option<ConcurrentQueryFuture> {
    let subnet = context.canister_subnet(request.effective_canister_id);
    Some(match subnet {
        Err(error) => {
            Box::pin(async move { OpOut::Error(PocketIcError::CanisterRequestRoutingError(error)) })
        }
        Ok(subnet) => {
            let nns_subnet_id = context
                .nns_subnet_id
                .expect("The NNS subnet should already exist if we are already executing requests");
            let delegation = context.delegation(subnet.get_subnet_id());
            let endpoint = match request.version {
                read_state::Version::V2 => ReadEndpoint::CanisterReadStateV2,
                read_state::Version::V3 => ReadEndpoint::CanisterReadStateV3,
            };
            let subnet_id = subnet.get_subnet_id();
            context.admit(
                subnet_id,
                endpoint,
                execute_read_state_request(
                    subnet,
                    nns_subnet_id,
                    delegation,
                    context.malicious_flags.clone(),
                    request.version,
                    read_state::Target::Canister,
                    PrincipalId(request.effective_canister_id.get().into()),
                    request.bytes.clone(),
                ),
            )
        }
    })
}

pub(super) fn subnet_read_state_request(
    request: &SubnetReadStateRequest,
    context: &ConcurrentQueryContext,
) -> Option<ConcurrentQueryFuture> {
    let subnet = context.subnet(request.subnet_id);
    Some(match subnet {
        Err(error) => {
            Box::pin(async move { OpOut::Error(PocketIcError::SubnetRequestRoutingError(error)) })
        }
        Ok(subnet) => {
            let nns_subnet_id = context
                .nns_subnet_id
                .expect("The NNS subnet should already exist if we are already executing requests");
            let delegation = context.delegation(subnet.get_subnet_id());
            let endpoint = match request.version {
                read_state::Version::V2 => ReadEndpoint::SubnetReadStateV2,
                read_state::Version::V3 => ReadEndpoint::SubnetReadStateV3,
            };
            let subnet_id = subnet.get_subnet_id();
            context.admit(
                subnet_id,
                endpoint,
                execute_read_state_request(
                    subnet,
                    nns_subnet_id,
                    delegation,
                    context.malicious_flags.clone(),
                    request.version,
                    read_state::Target::Subnet,
                    request.subnet_id.get(),
                    request.bytes.clone(),
                ),
            )
        }
    })
}

fn overloaded_response(endpoint: ReadEndpoint) -> ConcurrentQueryFuture {
    Box::pin(async move {
        if endpoint == ReadEndpoint::TypedQuery {
            // The typed PocketIC endpoint expects RawCanisterResult, not an
            // IC HTTP response. Preserve its retryable rejection shape.
            return OpOut::CanisterResult(Err(RejectResponse {
                reject_code: RejectCode::SysTransient,
                reject_message: "The service is overloaded.".to_string(),
                error_code: ErrorCode::CanisterQueueFull,
                certified: false,
            }));
        }
        // Identical status, body and content type to the replica HTTP router's
        // map_box_error_to_response(Overloaded) branch.
        let response = ic_http_endpoints_public::make_plaintext_response(
            StatusCode::TOO_MANY_REQUESTS,
            "The service is overloaded.".to_string(),
        );
        let response = into_api_response(response).await;
        let fut: ApiResponse = Box::pin(async move { response });
        OpOut::RawResponse(fut.shared())
    })
}

impl QueryRequest {
    pub(super) fn execute_on_subnet(
        &self,
        subnet: Arc<StateMachine>,
        delegation: Option<CertificateDelegation>,
        malicious_flags: MaliciousFlags,
    ) -> ConcurrentQueryFuture {
        let effective_principal_id = self.effective_principal_id;
        let bytes = self.bytes.clone();
        let version = self.version;
        Box::pin(async move {
            let subnet_id = subnet.get_subnet_id();
            let builder = delegation.map(|delegation| {
                NNSDelegationBuilder::try_new(
                    delegation.certificate,
                    subnet_id,
                    &subnet.replica_logger,
                )
                .unwrap()
            });
            let (_, delegation_rx) = watch::channel(builder);
            let node = &subnet.nodes[0];
            let query_handler = subnet.query_handler.lock().unwrap().clone();
            let mainnet_root_of_trust =
                IcRootOfTrust::from(icp_mainnet_root_public_key_for_testing());
            let svc = QueryServiceBuilder::builder(
                subnet.replica_logger.clone(),
                HttpHandlerMetrics::new(&MetricsRegistry::new()),
                node.node_id,
                Arc::new(PocketNodeSigner(node.node_signing_key.clone())),
                subnet.registry_client.clone(),
                Arc::new(StandaloneIngressSigVerifier),
                NNSDelegationReader::new(delegation_rx, subnet.replica_logger.clone()),
                query_handler,
                subnet_id,
                version,
            )
            .with_malicious_flags(malicious_flags)
            .with_time_source(subnet.time_source.clone())
            .with_additional_root_of_trust(mainnet_root_of_trust)
            .build_service();
            let uri = match version {
                query::Version::SubnetV3 => {
                    format!("/api/v3/subnet/{effective_principal_id}/query")
                }
                _ => format!(
                    "/api/{}/canister/{effective_principal_id}/query",
                    match version {
                        query::Version::V2 => "v2",
                        query::Version::V3 => "v3",
                        query::Version::SubnetV3 => unreachable!(),
                    }
                ),
            };
            let request = axum::http::Request::builder()
                .method(Method::POST)
                .header(CONTENT_TYPE, CONTENT_TYPE_CBOR)
                .uri(uri)
                .body(bytes.into())
                .unwrap();
            let response = svc.oneshot(request).await.unwrap();
            // Drain while the lifecycle guard still protects this native reader.
            let response = into_api_response(response).await;
            drop(subnet);
            let fut: ApiResponse = Box::pin(async move { response });
            OpOut::RawResponse(fut.shared())
        })
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn execute_read_state_request(
    subnet: Arc<StateMachine>,
    nns_subnet_id: SubnetId,
    delegation: Option<CertificateDelegation>,
    malicious_flags: MaliciousFlags,
    version: read_state::Version,
    target: read_state::Target,
    effective_principal: PrincipalId,
    bytes: Bytes,
) -> ConcurrentQueryFuture {
    Box::pin(async move {
        let subnet_id = subnet.get_subnet_id();
        let builder = delegation.map(|delegation| {
            NNSDelegationBuilder::try_new(delegation.certificate, subnet_id, &subnet.replica_logger)
                .unwrap()
        });
        let (_, delegation_rx) = watch::channel(builder);
        let mainnet_root_of_trust = IcRootOfTrust::from(icp_mainnet_root_public_key_for_testing());
        let svc = ReadStateServiceBuilder::builder(
            subnet.replica_logger.clone(),
            HttpHandlerMetrics::new(&MetricsRegistry::new()),
            subnet.state_manager.clone(),
            subnet.registry_client.clone(),
            Arc::new(StandaloneIngressSigVerifier),
            NNSDelegationReader::new(delegation_rx, subnet.replica_logger.clone()),
            nns_subnet_id,
            version,
            target,
        )
        .with_malicious_flags(malicious_flags)
        .with_time_source(subnet.time_source.clone())
        .with_additional_root_of_trust(mainnet_root_of_trust)
        .build_service();
        let version_str = match version {
            read_state::Version::V2 => "v2",
            read_state::Version::V3 => "v3",
        };
        let target_str = match target {
            read_state::Target::Canister => "canister",
            read_state::Target::Subnet => "subnet",
        };
        let request = axum::http::Request::builder()
            .method(Method::POST)
            .header(CONTENT_TYPE, CONTENT_TYPE_CBOR)
            .uri(format!(
                "/api/{version_str}/{target_str}/{effective_principal}/read_state"
            ))
            .body(bytes.into())
            .unwrap();
        let response = svc.oneshot(request).await.unwrap();
        let response = into_api_response(response).await;
        drop(subnet);
        let fut: ApiResponse = Box::pin(async move { response });
        OpOut::RawResponse(fut.shared())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context() -> ConcurrentQueryContext {
        ConcurrentQueryContext {
            subnets: BTreeMap::new(),
            routing_table: RoutingTable::new(),
            delegations: BTreeMap::new(),
            nns_subnet_id: None,
            malicious_flags: MaliciousFlags::default(),
            admission: ConcurrentQueryContext::shared_admission(None),
        }
    }

    fn subnet(n: u64) -> SubnetId {
        SubnetId::from(PrincipalId::new_subnet_test_id(n))
    }

    #[test]
    fn admission_matches_native_limits_and_releases_capacity() {
        let context = context();
        for endpoint in [ReadEndpoint::QueryV2, ReadEndpoint::CanisterReadStateV2] {
            let mut permits: Vec<_> = (0..endpoint.limit())
                .map(|_| context.try_admit(subnet(1), endpoint).unwrap())
                .collect();
            assert!(matches!(
                context.try_admit(subnet(1), endpoint),
                Err(TryAcquireError::NoPermits)
            ));
            drop(permits.pop());
            assert!(context.try_admit(subnet(1), endpoint).is_ok());
        }
    }

    #[test]
    fn admission_survives_context_clones_and_topology_refreshes() {
        let context = context();
        let clone = context.clone();
        let refreshed = ConcurrentQueryContext {
            admission: ConcurrentQueryContext::shared_admission(Some(&context)),
            ..context.clone()
        };
        let _permits: Vec<_> = (0..ReadEndpoint::CanisterReadStateV2.limit())
            .map(|_| {
                context
                    .try_admit(subnet(1), ReadEndpoint::CanisterReadStateV2)
                    .unwrap()
            })
            .collect();
        assert!(
            clone
                .try_admit(subnet(1), ReadEndpoint::CanisterReadStateV2)
                .is_err()
        );
        assert!(
            refreshed
                .try_admit(subnet(1), ReadEndpoint::CanisterReadStateV2)
                .is_err()
        );
        // The IC has distinct admission for each subnet and endpoint version.
        assert!(
            refreshed
                .try_admit(subnet(2), ReadEndpoint::CanisterReadStateV2)
                .is_ok()
        );
        assert!(
            refreshed
                .try_admit(subnet(1), ReadEndpoint::CanisterReadStateV3)
                .is_ok()
        );
        assert!(
            refreshed
                .try_admit(subnet(1), ReadEndpoint::SubnetReadStateV2)
                .is_ok()
        );
    }

    #[tokio::test]
    async fn http_overload_is_429_and_dropping_a_request_releases_its_permit() {
        let context = context();
        let endpoint = ReadEndpoint::QueryV3;
        let mut requests: Vec<_> = (0..endpoint.limit())
            .map(|_| context.admit(subnet(1), endpoint, Box::pin(std::future::pending())))
            .collect();
        let overloaded = context
            .admit(subnet(1), endpoint, Box::pin(async { OpOut::NoOutput }))
            .await;
        let OpOut::RawResponse(response) = overloaded else {
            panic!("expected native HTTP response");
        };
        let (status, headers, body) = response.await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(body, b"The service is overloaded.");
        assert_eq!(
            headers.get("content-type").unwrap(),
            b"text/plain; charset=utf-8"
        );
        drop(requests.pop());
        assert!(matches!(
            context
                .admit(subnet(1), endpoint, Box::pin(async { OpOut::NoOutput }))
                .await,
            OpOut::NoOutput
        ));
    }
}
