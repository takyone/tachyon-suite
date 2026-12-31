------------------------ MODULE CommonPermissionsAndNetwork ------------------------
(*
 * Shared cross-app formal safety specification for Tachyon Suite
 * (TachyonHub, TachyonNotch, TachyonBar, TachyonMixer):
 * - Fail-closed macOS TCC permissions (never prompts implicitly without explicit
 *   user trigger)
 * - Loopback-only local sockets (zero external network egress)
 * - Symlink-safe private (0600) configuration persistence
 * - Explicit-trigger update check gating and strict Stable channel pre-release rejection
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
    updateCheckExecuted,
    selectedChannel,
    admittedReleases

vars == <<
    userTriggered,
    prompted,
    localSocketEnabled,
    networkTargets,
    configWrites,
    symlinkWriteOccurred,
    userRequestedUpdateCheck,
    updateCheckExecuted,
    selectedChannel,
    admittedReleases
>>

Permissions == {"accessibility", "screen_recording", "automation"}
NetworkDomains == {"loopback", "remote"}
PathKinds == {"regular", "symlink"}
UpdateChannels == {"stable", "beta"}
ReleaseKinds == {"stable", "prerelease"}

TypeOK ==
    /\ userTriggered \subseteq Permissions
    /\ prompted \subseteq Permissions
    /\ localSocketEnabled \in BOOLEAN
    /\ networkTargets \subseteq NetworkDomains
    /\ configWrites \in 0..MaxConfigWrites
    /\ symlinkWriteOccurred \in BOOLEAN
    /\ userRequestedUpdateCheck \in BOOLEAN
    /\ updateCheckExecuted \in BOOLEAN
    /\ selectedChannel \in UpdateChannels
    /\ admittedReleases \subseteq (UpdateChannels \X ReleaseKinds)

(* Fail-closed default state: zero prompts, local socket disabled, zero network targets, Stable channel. *)
Init ==
    /\ userTriggered = {}
    /\ prompted = {}
    /\ localSocketEnabled = FALSE
    /\ networkTargets = {}
    /\ configWrites = 0
    /\ symlinkWriteOccurred = FALSE
    /\ userRequestedUpdateCheck = FALSE
    /\ updateCheckExecuted = FALSE
    /\ selectedChannel = "stable"
    /\ admittedReleases = {}

(* User explicitly clicks a permission button in Settings. *)
UserTriggerPermission(p) ==
    /\ p \in Permissions
    /\ p \notin userTriggered
    /\ userTriggered' = userTriggered \cup {p}
    /\ UNCHANGED <<prompted, localSocketEnabled, networkTargets, configWrites, symlinkWriteOccurred, userRequestedUpdateCheck, updateCheckExecuted, selectedChannel, admittedReleases>>

(* App invokes the macOS TCC prompt strictly after explicit user action. *)
RequestTccPrompt(p) ==
    /\ p \in Permissions
    /\ p \in userTriggered
    /\ p \notin prompted
    /\ prompted' = prompted \cup {p}
    /\ UNCHANGED <<userTriggered, localSocketEnabled, networkTargets, configWrites, symlinkWriteOccurred, userRequestedUpdateCheck, updateCheckExecuted, selectedChannel, admittedReleases>>

(* User revokes or resets a permission workflow. *)
RevokePermissionConsent(p) ==
    /\ p \in userTriggered
    /\ userTriggered' = userTriggered \ {p}
    /\ prompted' = prompted \ {p}
    /\ UNCHANGED <<localSocketEnabled, networkTargets, configWrites, symlinkWriteOccurred, userRequestedUpdateCheck, updateCheckExecuted, selectedChannel, admittedReleases>>

(* User opts into a local Unix/loopback IPC feature. *)
EnableLocalSocket ==
    /\ ~localSocketEnabled
    /\ localSocketEnabled' = TRUE
    /\ UNCHANGED <<userTriggered, prompted, networkTargets, configWrites, symlinkWriteOccurred, userRequestedUpdateCheck, updateCheckExecuted, selectedChannel, admittedReleases>>

(* User disables local IPC: clears active loopback targets immediately. *)
DisableLocalSocket ==
    /\ localSocketEnabled
    /\ localSocketEnabled' = FALSE
    /\ networkTargets' = {}
    /\ UNCHANGED <<userTriggered, prompted, configWrites, symlinkWriteOccurred, userRequestedUpdateCheck, updateCheckExecuted, selectedChannel, admittedReleases>>

(* Attempt a network request: validate_loopback_endpoint admits loopback only
 * when opted in, and fails closed on every remote destination. *)
AttemptNetworkCall(domain) ==
    /\ domain \in NetworkDomains
    /\ IF localSocketEnabled /\ domain = "loopback"
       THEN
           /\ networkTargets' = networkTargets \cup {"loopback"}
           /\ UNCHANGED <<userTriggered, prompted, localSocketEnabled, configWrites, symlinkWriteOccurred, userRequestedUpdateCheck, updateCheckExecuted, selectedChannel, admittedReleases>>
       ELSE
           UNCHANGED vars

(* Atomic 0600 configuration write: strictly refuses symlink targets. *)
WritePrivateConfig(kind) ==
    /\ kind \in PathKinds
    /\ IF kind = "regular" /\ configWrites < MaxConfigWrites
       THEN
           /\ configWrites' = configWrites + 1
           /\ symlinkWriteOccurred' = FALSE
           /\ UNCHANGED <<userTriggered, prompted, localSocketEnabled, networkTargets, userRequestedUpdateCheck, updateCheckExecuted, selectedChannel, admittedReleases>>
       ELSE
           UNCHANGED vars

(* User explicitly clicks "Check for Updates..." or runs `tyhub update [--channel stable|beta]`. *)
UserTriggerUpdateCheck(ch) ==
    /\ ch \in UpdateChannels
    /\ ~userRequestedUpdateCheck
    /\ userRequestedUpdateCheck' = TRUE
    /\ selectedChannel' = ch
    /\ UNCHANGED <<userTriggered, prompted, localSocketEnabled, networkTargets, configWrites, symlinkWriteOccurred, updateCheckExecuted, admittedReleases>>

(* App queries the pinned read-only GitHub Releases endpoint strictly after explicit trigger. *)
ExecutePinnedUpdateCheck ==
    /\ userRequestedUpdateCheck
    /\ ~updateCheckExecuted
    /\ updateCheckExecuted' = TRUE
    /\ UNCHANGED <<userTriggered, prompted, localSocketEnabled, networkTargets, configWrites, symlinkWriteOccurred, userRequestedUpdateCheck, selectedChannel, admittedReleases>>

(* Channel eligibility filter: Stable strictly rejects prereleases; Beta accepts both prereleases and stable releases. *)
AdmitReleaseCandidate(kind) ==
    /\ kind \in ReleaseKinds
    /\ updateCheckExecuted
    /\ IF selectedChannel = "beta" \/ kind = "stable"
       THEN
           /\ admittedReleases' = admittedReleases \cup {<<selectedChannel, kind>>}
           /\ UNCHANGED <<userTriggered, prompted, localSocketEnabled, networkTargets, configWrites, symlinkWriteOccurred, userRequestedUpdateCheck, updateCheckExecuted, selectedChannel>>
       ELSE
           UNCHANGED vars

Next ==
    \/ \E p \in Permissions : UserTriggerPermission(p)
    \/ \E p \in Permissions : RequestTccPrompt(p)
    \/ \E p \in Permissions : RevokePermissionConsent(p)
    \/ EnableLocalSocket
    \/ DisableLocalSocket
    \/ \E d \in NetworkDomains : AttemptNetworkCall(d)
    \/ \E k \in PathKinds : WritePrivateConfig(k)
    \/ \E ch \in UpdateChannels : UserTriggerUpdateCheck(ch)
    \/ ExecutePinnedUpdateCheck
    \/ \E rk \in ReleaseKinds : AdmitReleaseCandidate(rk)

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

NoPrereleaseOnStableChannel ==
    <<"stable", "prerelease">> \notin admittedReleases

ReleaseAdmissionRequiresExplicitCheck ==
    (admittedReleases # {}) => (userRequestedUpdateCheck /\ updateCheckExecuted)

=============================================================================
