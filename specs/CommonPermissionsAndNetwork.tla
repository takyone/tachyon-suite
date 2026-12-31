------------------------ MODULE CommonPermissionsAndNetwork ------------------------
(*
 * Shared cross-app formal safety specification for Tachyon Suite
 * (TachyonHub, TachyonNotch, TachyonBar, TachyonMixer):
 * - Fail-closed macOS TCC permissions (never prompts implicitly without explicit
 *   user trigger)
 * - Loopback-only local sockets (zero external network egress)
 * - Symlink-safe private (0600) configuration persistence
 *
 * Verified with sTLA+ (native TLC, zero Java):
 *   stla tlc -cleanup -config specs/CommonPermissionsAndNetwork.cfg specs/CommonPermissionsAndNetwork.tla
 *)
EXTENDS Naturals, FiniteSets

CONSTANTS MaxConfigWrites

VARIABLES
    userTriggered,
    prompted,
    localSocketEnabled,
    networkTargets,
    configWrites,
    symlinkWriteOccurred,
    userRequestedUpdateCheck,
    updateCheckExecuted

vars == <<
    userTriggered,
    prompted,
    localSocketEnabled,
    networkTargets,
    configWrites,
    symlinkWriteOccurred,
    userRequestedUpdateCheck,
    updateCheckExecuted
>>

Permissions == {"accessibility", "screen_recording", "automation"}
NetworkDomains == {"loopback", "remote"}
PathKinds == {"regular", "symlink"}

TypeOK ==
    /\ userTriggered \subseteq Permissions
    /\ prompted \subseteq Permissions
    /\ localSocketEnabled \in BOOLEAN
    /\ networkTargets \subseteq NetworkDomains
    /\ configWrites \in 0..MaxConfigWrites
    /\ symlinkWriteOccurred \in BOOLEAN
    /\ userRequestedUpdateCheck \in BOOLEAN
    /\ updateCheckExecuted \in BOOLEAN

(* Fail-closed default state: zero prompts, local socket disabled, zero network targets. *)
Init ==
    /\ userTriggered = {}
    /\ prompted = {}
    /\ localSocketEnabled = FALSE
    /\ networkTargets = {}
    /\ configWrites = 0
    /\ symlinkWriteOccurred = FALSE
    /\ userRequestedUpdateCheck = FALSE
    /\ updateCheckExecuted = FALSE

(* User explicitly clicks a permission button in Settings. *)
UserTriggerPermission(p) ==
    /\ p \in Permissions
    /\ p \notin userTriggered
    /\ userTriggered' = userTriggered \cup {p}
    /\ UNCHANGED <<prompted, localSocketEnabled, networkTargets, configWrites, symlinkWriteOccurred, userRequestedUpdateCheck, updateCheckExecuted>>

(* App invokes the macOS TCC prompt strictly after explicit user action. *)
RequestTccPrompt(p) ==
    /\ p \in Permissions
    /\ p \in userTriggered
    /\ p \notin prompted
    /\ prompted' = prompted \cup {p}
    /\ UNCHANGED <<userTriggered, localSocketEnabled, networkTargets, configWrites, symlinkWriteOccurred, userRequestedUpdateCheck, updateCheckExecuted>>

(* User revokes or resets a permission workflow. *)
RevokePermissionConsent(p) ==
    /\ p \in userTriggered
    /\ userTriggered' = userTriggered \ {p}
    /\ prompted' = prompted \ {p}
    /\ UNCHANGED <<localSocketEnabled, networkTargets, configWrites, symlinkWriteOccurred, userRequestedUpdateCheck, updateCheckExecuted>>

(* User opts into a local Unix/loopback IPC feature. *)
EnableLocalSocket ==
    /\ ~localSocketEnabled
    /\ localSocketEnabled' = TRUE
    /\ UNCHANGED <<userTriggered, prompted, networkTargets, configWrites, symlinkWriteOccurred, userRequestedUpdateCheck, updateCheckExecuted>>

(* User disables local IPC: clears active loopback targets immediately. *)
DisableLocalSocket ==
    /\ localSocketEnabled
    /\ localSocketEnabled' = FALSE
    /\ networkTargets' = {}
    /\ UNCHANGED <<userTriggered, prompted, configWrites, symlinkWriteOccurred, userRequestedUpdateCheck, updateCheckExecuted>>

(* Attempt a network request: validate_loopback_endpoint admits loopback only
 * when opted in, and fails closed on every remote destination. *)
AttemptNetworkCall(domain) ==
    /\ domain \in NetworkDomains
    /\ IF localSocketEnabled /\ domain = "loopback"
       THEN
           /\ networkTargets' = networkTargets \cup {"loopback"}
           /\ UNCHANGED <<userTriggered, prompted, localSocketEnabled, configWrites, symlinkWriteOccurred, userRequestedUpdateCheck, updateCheckExecuted>>
       ELSE
           UNCHANGED vars

(* Atomic 0600 configuration write: strictly refuses symlink targets. *)
WritePrivateConfig(kind) ==
    /\ kind \in PathKinds
    /\ IF kind = "regular" /\ configWrites < MaxConfigWrites
       THEN
           /\ configWrites' = configWrites + 1
           /\ symlinkWriteOccurred' = FALSE
           /\ UNCHANGED <<userTriggered, prompted, localSocketEnabled, networkTargets, userRequestedUpdateCheck, updateCheckExecuted>>
       ELSE
           UNCHANGED vars

(* User explicitly clicks "Check for Updates..." or runs `tyhub update`. *)
UserTriggerUpdateCheck ==
    /\ ~userRequestedUpdateCheck
    /\ userRequestedUpdateCheck' = TRUE
    /\ UNCHANGED <<userTriggered, prompted, localSocketEnabled, networkTargets, configWrites, symlinkWriteOccurred, updateCheckExecuted>>

(* App queries the pinned read-only GitHub Releases endpoint strictly after explicit trigger. *)
ExecutePinnedUpdateCheck ==
    /\ userRequestedUpdateCheck
    /\ ~updateCheckExecuted
    /\ updateCheckExecuted' = TRUE
    /\ UNCHANGED <<userTriggered, prompted, localSocketEnabled, networkTargets, configWrites, symlinkWriteOccurred, userRequestedUpdateCheck>>

Next ==
    \/ \E p \in Permissions : UserTriggerPermission(p)
    \/ \E p \in Permissions : RequestTccPrompt(p)
    \/ \E p \in Permissions : RevokePermissionConsent(p)
    \/ EnableLocalSocket
    \/ DisableLocalSocket
    \/ \E d \in NetworkDomains : AttemptNetworkCall(d)
    \/ \E k \in PathKinds : WritePrivateConfig(k)
    \/ UserTriggerUpdateCheck
    \/ ExecutePinnedUpdateCheck

Spec == Init /\ [][Next]_vars

(* === Safety Invariants === *)
NoImplicitTccPrompt ==
    prompted \subseteq userTriggered

LoopbackOnlyWhenEnabled ==
    ("loopback" \in networkTargets) => localSocketEnabled

ZeroRemoteEgress ==
    "remote" \notin networkTargets

NoSymlinkOverwrite ==
    ~symlinkWriteOccurred

NoImplicitUpdateCheck ==
    updateCheckExecuted => userRequestedUpdateCheck

=============================================================================
