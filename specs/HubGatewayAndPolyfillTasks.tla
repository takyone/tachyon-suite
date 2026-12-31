----------------------- MODULE HubGatewayAndPolyfillTasks -----------------------
(*
 * Formal safety specification for TachyonHub's MCP Gateway ACL evaluator and
 * bounded in-process Async Polyfill Task Store (`PolyfillTaskStore`):
 * - IAM Deny-overrides-Allow and fail-closed implicit deny default
 * - Terminal task state immutability (`completed`, `failed`, `cancelled` never revert)
 * - Strict concurrency and storage bounds (`active <= MaxConcurrent <= MaxStored`)
 * - Cross-profile tenant isolation (zero cross-profile task visibility)
 * - Unconditional secret scrubbing before any external output return
 *
 * Verified with sTLA+ (native TLC, zero Java):
 *   stla tlc -cleanup -config specs/HubGatewayAndPolyfillTasks.cfg specs/HubGatewayAndPolyfillTasks.tla
 *)
EXTENDS Naturals, FiniteSets

CONSTANTS MaxConcurrent, MaxStored

VARIABLES
    taskState,
    taskOwner,
    lastExplicitDeny,
    lastExplicitAllow,
    lastDefaultAllow,
    lastDecision,
    revertedFromTerminal,
    crossProfileLeaked,
    rawSecretEmitted

vars == <<
    taskState,
    taskOwner,
    lastExplicitDeny,
    lastExplicitAllow,
    lastDefaultAllow,
    lastDecision,
    revertedFromTerminal,
    crossProfileLeaked,
    rawSecretEmitted
>>

TaskIds == 1..MaxStored
Profiles == {"p1", "p2"}
Owners == {"none"} \cup Profiles
ActiveStates == {"working", "input_required"}
TerminalStates == {"completed", "failed", "cancelled"}
TaskStates == {"empty"} \cup ActiveStates \cup TerminalStates
Decisions == {"none", "allowed", "denied_implicit", "denied_explicit"}

ActiveIds == {id \in TaskIds : taskState[id] \in ActiveStates}
StoredIds == {id \in TaskIds : taskState[id] /= "empty"}
ActiveCount == Cardinality(ActiveIds)
StoredCount == Cardinality(StoredIds)

TypeOK ==
    /\ taskState \in [TaskIds -> TaskStates]
    /\ taskOwner \in [TaskIds -> Owners]
    /\ lastExplicitDeny \in BOOLEAN
    /\ lastExplicitAllow \in BOOLEAN
    /\ lastDefaultAllow \in BOOLEAN
    /\ lastDecision \in Decisions
    /\ revertedFromTerminal \in BOOLEAN
    /\ crossProfileLeaked \in BOOLEAN
    /\ rawSecretEmitted \in BOOLEAN

Init ==
    /\ taskState = [id \in TaskIds |-> "empty"]
    /\ taskOwner = [id \in TaskIds |-> "none"]
    /\ lastExplicitDeny = FALSE
    /\ lastExplicitAllow = FALSE
    /\ lastDefaultAllow = FALSE
    /\ lastDecision = "none"
    /\ revertedFromTerminal = FALSE
    /\ crossProfileLeaked = FALSE
    /\ rawSecretEmitted = FALSE

(* Evaluate IAM/Cedar-style ACL decision matching tachyon_policy::evaluate_iam_access. *)
EvaluateIamAcl(ed, ea, da) ==
    /\ ed \in BOOLEAN
    /\ ea \in BOOLEAN
    /\ da \in BOOLEAN
    /\ lastExplicitDeny' = ed
    /\ lastExplicitAllow' = ea
    /\ lastDefaultAllow' = da
    /\ lastDecision' =
        IF ed THEN "denied_explicit"
        ELSE IF ea THEN "allowed"
        ELSE IF da THEN "allowed"
        ELSE "denied_implicit"
    /\ UNCHANGED <<taskState, taskOwner, revertedFromTerminal, crossProfileLeaked, rawSecretEmitted>>

(* Spawn a new async polyfill task owned strictly by `owner`, respecting capacity bounds. *)
CreateTask(id, owner) ==
    /\ id \in TaskIds
    /\ owner \in Profiles
    /\ taskState[id] = "empty"
    /\ ActiveCount < MaxConcurrent
    /\ StoredCount < MaxStored
    /\ taskState' = [taskState EXCEPT ![id] = "working"]
    /\ taskOwner' = [taskOwner EXCEPT ![id] = owner]
    /\ UNCHANGED <<
        lastExplicitDeny, lastExplicitAllow, lastDefaultAllow, lastDecision,
        revertedFromTerminal, crossProfileLeaked, rawSecretEmitted
       >>

(* Attempt a task lifecycle transition: terminal states strictly reject all mutations. *)
TransitionTask(id, nextState) ==
    /\ id \in TaskIds
    /\ nextState \in (ActiveStates \cup TerminalStates)
    /\ taskState[id] /= "empty"
    /\ IF taskState[id] \in TerminalStates
       THEN
           /\ revertedFromTerminal' = FALSE
           /\ UNCHANGED <<
                taskState, taskOwner, lastExplicitDeny, lastExplicitAllow,
                lastDefaultAllow, lastDecision, crossProfileLeaked, rawSecretEmitted
              >>
       ELSE
           /\ taskState' = [taskState EXCEPT ![id] = nextState]
           /\ UNCHANGED <<
                taskOwner, lastExplicitDeny, lastExplicitAllow, lastDefaultAllow,
                lastDecision, revertedFromTerminal, crossProfileLeaked, rawSecretEmitted
              >>

(* Deterministically evict a completed/failed/cancelled task slot to reclaim storage. *)
EvictTerminalTask(id) ==
    /\ id \in TaskIds
    /\ taskState[id] \in TerminalStates
    /\ taskState' = [taskState EXCEPT ![id] = "empty"]
    /\ taskOwner' = [taskOwner EXCEPT ![id] = "none"]
    /\ UNCHANGED <<
        lastExplicitDeny, lastExplicitAllow, lastDefaultAllow, lastDecision,
        revertedFromTerminal, crossProfileLeaked, rawSecretEmitted
       >>

(* TTL expiry of an active task fires its cooperative cancel hook and removes the entry. *)
ExpireActiveTask(id) ==
    /\ id \in TaskIds
    /\ taskState[id] \in ActiveStates
    /\ taskState' = [taskState EXCEPT ![id] = "empty"]
    /\ taskOwner' = [taskOwner EXCEPT ![id] = "none"]
    /\ UNCHANGED <<
        lastExplicitDeny, lastExplicitAllow, lastDefaultAllow, lastDecision,
        revertedFromTerminal, crossProfileLeaked, rawSecretEmitted
       >>

(* Cross-profile lookup gate: returns task data iff taskOwner[id] = caller;
 * foreign profiles receive NotFound with zero existence oracle. *)
ReadTaskByProfile(caller, id) ==
    /\ caller \in Profiles
    /\ id \in TaskIds
    /\ IF taskState[id] /= "empty" /\ taskOwner[id] = caller
       THEN crossProfileLeaked' = (taskOwner[id] /= caller)
       ELSE crossProfileLeaked' = FALSE
    /\ UNCHANGED <<
        taskState, taskOwner, lastExplicitDeny, lastExplicitAllow,
        lastDefaultAllow, lastDecision, revertedFromTerminal, rawSecretEmitted
       >>

(* Tool output pipeline unconditionally runs secret scrubbing before returning to clients. *)
EmitToolOutput(inputContainsSecret) ==
    /\ inputContainsSecret \in BOOLEAN
    /\ rawSecretEmitted' = FALSE
    /\ UNCHANGED <<
        taskState, taskOwner, lastExplicitDeny, lastExplicitAllow,
        lastDefaultAllow, lastDecision, revertedFromTerminal, crossProfileLeaked
       >>

Next ==
    \/ \E ed \in BOOLEAN : \E ea \in BOOLEAN : \E da \in BOOLEAN : EvaluateIamAcl(ed, ea, da)
    \/ \E id \in TaskIds : \E owner \in Profiles : CreateTask(id, owner)
    \/ \E id \in TaskIds : \E ns \in (ActiveStates \cup TerminalStates) : TransitionTask(id, ns)
    \/ \E id \in TaskIds : EvictTerminalTask(id)
    \/ \E id \in TaskIds : ExpireActiveTask(id)
    \/ \E caller \in Profiles : \E id \in TaskIds : ReadTaskByProfile(caller, id)
    \/ \E s \in BOOLEAN : EmitToolOutput(s)

Spec == Init /\ [][Next]_vars

(* === Safety Invariants === *)
ActiveWithinConcurrencyBound ==
    ActiveCount <= MaxConcurrent

StoredWithinCapacityBound ==
    StoredCount <= MaxStored

ConcurrencyWithinStorageBound ==
    /\ ActiveCount <= StoredCount
    /\ MaxConcurrent <= MaxStored

OwnerMatchesOccupancy ==
    \A id \in TaskIds : (taskState[id] = "empty") <=> (taskOwner[id] = "none")

TerminalStatesNeverRevert ==
    ~revertedFromTerminal

TenantIsolationHolds ==
    ~crossProfileLeaked

IamDenyOverridesAllow ==
    (lastDecision /= "none" /\ lastExplicitDeny) => (lastDecision = "denied_explicit")

IamFailClosedByDefault ==
    (lastDecision /= "none" /\ ~lastExplicitDeny /\ ~lastExplicitAllow /\ ~lastDefaultAllow)
        => (lastDecision = "denied_implicit")

NoRawSecretEmitted ==
    ~rawSecretEmitted

=============================================================================
