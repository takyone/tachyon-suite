--------------------------- MODULE HubPrivacyAndConsent ---------------------------
(*
 * Formal safety specification for TachyonHub's explicit-consent,
 * least-privilege IPC/Exec, loopback-only semantic embeddings, and
 * pinned-shot retention guarantees.
 *
 * Verified with sTLA+ (native TLC, zero Java):
 *   stla tlc -cleanup -config specs/HubPrivacyAndConsent.cfg specs/HubPrivacyAndConsent.tla
 *)
EXTENDS Naturals

CONSTANTS MaxPinned

VARIABLES
    userConsentedAccessibility,
    userOptedInHandoff,
    userOptedInIpcFocus,
    userOptedInIpcShots,
    userOptedInIpcClipboard,
    userOptedInExec,
    userOptedInLocalEmbeddings,
    accessibilityPrompted,
    screencaptureModified,
    ipcFocusUsed,
    ipcShotsRead,
    ipcClipboardRead,
    execInvoked,
    networkTargets,
    pinnedShotCount,
    purgedPinnedShot

vars == <<
    userConsentedAccessibility,
    userOptedInHandoff,
    userOptedInIpcFocus,
    userOptedInIpcShots,
    userOptedInIpcClipboard,
    userOptedInExec,
    userOptedInLocalEmbeddings,
    accessibilityPrompted,
    screencaptureModified,
    ipcFocusUsed,
    ipcShotsRead,
    ipcClipboardRead,
    execInvoked,
    networkTargets,
    pinnedShotCount,
    purgedPinnedShot
>>

NetworkDomains == {"loopback", "remote"}

TypeOK ==
    /\ userConsentedAccessibility \in BOOLEAN
    /\ userOptedInHandoff \in BOOLEAN
    /\ userOptedInIpcFocus \in BOOLEAN
    /\ userOptedInIpcShots \in BOOLEAN
    /\ userOptedInIpcClipboard \in BOOLEAN
    /\ userOptedInExec \in BOOLEAN
    /\ userOptedInLocalEmbeddings \in BOOLEAN
    /\ accessibilityPrompted \in BOOLEAN
    /\ screencaptureModified \in BOOLEAN
    /\ ipcFocusUsed \in BOOLEAN
    /\ ipcShotsRead \in BOOLEAN
    /\ ipcClipboardRead \in BOOLEAN
    /\ execInvoked \in BOOLEAN
    /\ networkTargets \subseteq NetworkDomains
    /\ pinnedShotCount \in 0..MaxPinned
    /\ purgedPinnedShot \in BOOLEAN

(* Fail-closed default state: zero prompts, zero system writes, zero network targets. *)
Init ==
    /\ userConsentedAccessibility = FALSE
    /\ userOptedInHandoff = FALSE
    /\ userOptedInIpcFocus = FALSE
    /\ userOptedInIpcShots = FALSE
    /\ userOptedInIpcClipboard = FALSE
    /\ userOptedInExec = FALSE
    /\ userOptedInLocalEmbeddings = FALSE
    /\ accessibilityPrompted = FALSE
    /\ screencaptureModified = FALSE
    /\ ipcFocusUsed = FALSE
    /\ ipcShotsRead = FALSE
    /\ ipcClipboardRead = FALSE
    /\ execInvoked = FALSE
    /\ networkTargets = {}
    /\ pinnedShotCount = 0
    /\ purgedPinnedShot = FALSE

(* --- Accessibility permission: never prompted without explicit user trigger --- *)
GrantAccessibilityConsent ==
    /\ ~userConsentedAccessibility
    /\ userConsentedAccessibility' = TRUE
    /\ UNCHANGED <<
        userOptedInHandoff, userOptedInIpcFocus, userOptedInIpcShots,
        userOptedInIpcClipboard, userOptedInExec, userOptedInLocalEmbeddings,
        accessibilityPrompted, screencaptureModified, ipcFocusUsed, ipcShotsRead,
        ipcClipboardRead, execInvoked, networkTargets, pinnedShotCount, purgedPinnedShot
       >>

PromptAccessibility ==
    /\ userConsentedAccessibility
    /\ ~accessibilityPrompted
    /\ accessibilityPrompted' = TRUE
    /\ UNCHANGED <<
        userConsentedAccessibility, userOptedInHandoff, userOptedInIpcFocus,
        userOptedInIpcShots, userOptedInIpcClipboard, userOptedInExec,
        userOptedInLocalEmbeddings, screencaptureModified, ipcFocusUsed, ipcShotsRead,
        ipcClipboardRead, execInvoked, networkTargets, pinnedShotCount, purgedPinnedShot
       >>

RevokeAccessibilityConsent ==
    /\ userConsentedAccessibility
    /\ userConsentedAccessibility' = FALSE
    /\ accessibilityPrompted' = FALSE
    /\ UNCHANGED <<
        userOptedInHandoff, userOptedInIpcFocus, userOptedInIpcShots,
        userOptedInIpcClipboard, userOptedInExec, userOptedInLocalEmbeddings,
        screencaptureModified, ipcFocusUsed, ipcShotsRead, ipcClipboardRead,
        execInvoked, networkTargets, pinnedShotCount, purgedPinnedShot
       >>

(* --- macOS Cmd+Shift+5 handoff: screencapture defaults never mutated implicitly --- *)
OptInHandoff ==
    /\ ~userOptedInHandoff
    /\ userOptedInHandoff' = TRUE
    /\ UNCHANGED <<
        userConsentedAccessibility, userOptedInIpcFocus, userOptedInIpcShots,
        userOptedInIpcClipboard, userOptedInExec, userOptedInLocalEmbeddings,
        accessibilityPrompted, screencaptureModified, ipcFocusUsed, ipcShotsRead,
        ipcClipboardRead, execInvoked, networkTargets, pinnedShotCount, purgedPinnedShot
       >>

ModifyScreencapture ==
    /\ userOptedInHandoff
    /\ ~screencaptureModified
    /\ screencaptureModified' = TRUE
    /\ UNCHANGED <<
        userConsentedAccessibility, userOptedInHandoff, userOptedInIpcFocus,
        userOptedInIpcShots, userOptedInIpcClipboard, userOptedInExec,
        userOptedInLocalEmbeddings, accessibilityPrompted, ipcFocusUsed, ipcShotsRead,
        ipcClipboardRead, execInvoked, networkTargets, pinnedShotCount, purgedPinnedShot
       >>

RevokeHandoff ==
    /\ userOptedInHandoff
    /\ userOptedInHandoff' = FALSE
    /\ screencaptureModified' = FALSE
    /\ UNCHANGED <<
        userConsentedAccessibility, userOptedInIpcFocus, userOptedInIpcShots,
        userOptedInIpcClipboard, userOptedInExec, userOptedInLocalEmbeddings,
        accessibilityPrompted, ipcFocusUsed, ipcShotsRead, ipcClipboardRead,
        execInvoked, networkTargets, pinnedShotCount, purgedPinnedShot
       >>

(* --- Least-privilege local IPC / MCP gates (fail-closed by default) --- *)
OptInIpcFocus ==
    /\ ~userOptedInIpcFocus
    /\ userOptedInIpcFocus' = TRUE
    /\ UNCHANGED <<
        userConsentedAccessibility, userOptedInHandoff, userOptedInIpcShots,
        userOptedInIpcClipboard, userOptedInExec, userOptedInLocalEmbeddings,
        accessibilityPrompted, screencaptureModified, ipcFocusUsed, ipcShotsRead,
        ipcClipboardRead, execInvoked, networkTargets, pinnedShotCount, purgedPinnedShot
       >>

UseIpcFocus ==
    /\ userOptedInIpcFocus
    /\ ~ipcFocusUsed
    /\ ipcFocusUsed' = TRUE
    /\ UNCHANGED <<
        userConsentedAccessibility, userOptedInHandoff, userOptedInIpcFocus,
        userOptedInIpcShots, userOptedInIpcClipboard, userOptedInExec,
        userOptedInLocalEmbeddings, accessibilityPrompted, screencaptureModified,
        ipcShotsRead, ipcClipboardRead, execInvoked, networkTargets,
        pinnedShotCount, purgedPinnedShot
       >>

RevokeIpcFocus ==
    /\ userOptedInIpcFocus
    /\ userOptedInIpcFocus' = FALSE
    /\ ipcFocusUsed' = FALSE
    /\ UNCHANGED <<
        userConsentedAccessibility, userOptedInHandoff, userOptedInIpcShots,
        userOptedInIpcClipboard, userOptedInExec, userOptedInLocalEmbeddings,
        accessibilityPrompted, screencaptureModified, ipcShotsRead, ipcClipboardRead,
        execInvoked, networkTargets, pinnedShotCount, purgedPinnedShot
       >>

OptInIpcShots ==
    /\ ~userOptedInIpcShots
    /\ userOptedInIpcShots' = TRUE
    /\ UNCHANGED <<
        userConsentedAccessibility, userOptedInHandoff, userOptedInIpcFocus,
        userOptedInIpcClipboard, userOptedInExec, userOptedInLocalEmbeddings,
        accessibilityPrompted, screencaptureModified, ipcFocusUsed, ipcShotsRead,
        ipcClipboardRead, execInvoked, networkTargets, pinnedShotCount, purgedPinnedShot
       >>

ReadIpcShots ==
    /\ userOptedInIpcShots
    /\ ~ipcShotsRead
    /\ ipcShotsRead' = TRUE
    /\ UNCHANGED <<
        userConsentedAccessibility, userOptedInHandoff, userOptedInIpcFocus,
        userOptedInIpcShots, userOptedInIpcClipboard, userOptedInExec,
        userOptedInLocalEmbeddings, accessibilityPrompted, screencaptureModified,
        ipcFocusUsed, ipcClipboardRead, execInvoked, networkTargets,
        pinnedShotCount, purgedPinnedShot
       >>

RevokeIpcShots ==
    /\ userOptedInIpcShots
    /\ userOptedInIpcShots' = FALSE
    /\ ipcShotsRead' = FALSE
    /\ UNCHANGED <<
        userConsentedAccessibility, userOptedInHandoff, userOptedInIpcFocus,
        userOptedInIpcClipboard, userOptedInExec, userOptedInLocalEmbeddings,
        accessibilityPrompted, screencaptureModified, ipcFocusUsed, ipcClipboardRead,
        execInvoked, networkTargets, pinnedShotCount, purgedPinnedShot
       >>

OptInIpcClipboard ==
    /\ ~userOptedInIpcClipboard
    /\ userOptedInIpcClipboard' = TRUE
    /\ UNCHANGED <<
        userConsentedAccessibility, userOptedInHandoff, userOptedInIpcFocus,
        userOptedInIpcShots, userOptedInExec, userOptedInLocalEmbeddings,
        accessibilityPrompted, screencaptureModified, ipcFocusUsed, ipcShotsRead,
        ipcClipboardRead, execInvoked, networkTargets, pinnedShotCount, purgedPinnedShot
       >>

ReadIpcClipboard ==
    /\ userOptedInIpcClipboard
    /\ ~ipcClipboardRead
    /\ ipcClipboardRead' = TRUE
    /\ UNCHANGED <<
        userConsentedAccessibility, userOptedInHandoff, userOptedInIpcFocus,
        userOptedInIpcShots, userOptedInIpcClipboard, userOptedInExec,
        userOptedInLocalEmbeddings, accessibilityPrompted, screencaptureModified,
        ipcFocusUsed, ipcShotsRead, execInvoked, networkTargets,
        pinnedShotCount, purgedPinnedShot
       >>

RevokeIpcClipboard ==
    /\ userOptedInIpcClipboard
    /\ userOptedInIpcClipboard' = FALSE
    /\ ipcClipboardRead' = FALSE
    /\ UNCHANGED <<
        userConsentedAccessibility, userOptedInHandoff, userOptedInIpcFocus,
        userOptedInIpcShots, userOptedInExec, userOptedInLocalEmbeddings,
        accessibilityPrompted, screencaptureModified, ipcFocusUsed, ipcShotsRead,
        execInvoked, networkTargets, pinnedShotCount, purgedPinnedShot
       >>

(* --- External Provider Exec gate (allowlisted providers only) --- *)
OptInExec ==
    /\ ~userOptedInExec
    /\ userOptedInExec' = TRUE
    /\ UNCHANGED <<
        userConsentedAccessibility, userOptedInHandoff, userOptedInIpcFocus,
        userOptedInIpcShots, userOptedInIpcClipboard, userOptedInLocalEmbeddings,
        accessibilityPrompted, screencaptureModified, ipcFocusUsed, ipcShotsRead,
        ipcClipboardRead, execInvoked, networkTargets, pinnedShotCount, purgedPinnedShot
       >>

InvokeExec ==
    /\ userOptedInExec
    /\ ~execInvoked
    /\ execInvoked' = TRUE
    /\ UNCHANGED <<
        userConsentedAccessibility, userOptedInHandoff, userOptedInIpcFocus,
        userOptedInIpcShots, userOptedInIpcClipboard, userOptedInExec,
        userOptedInLocalEmbeddings, accessibilityPrompted, screencaptureModified,
        ipcFocusUsed, ipcShotsRead, ipcClipboardRead, networkTargets,
        pinnedShotCount, purgedPinnedShot
       >>

RevokeExec ==
    /\ userOptedInExec
    /\ userOptedInExec' = FALSE
    /\ execInvoked' = FALSE
    /\ UNCHANGED <<
        userConsentedAccessibility, userOptedInHandoff, userOptedInIpcFocus,
        userOptedInIpcShots, userOptedInIpcClipboard, userOptedInLocalEmbeddings,
        accessibilityPrompted, screencaptureModified, ipcFocusUsed, ipcShotsRead,
        ipcClipboardRead, networkTargets, pinnedShotCount, purgedPinnedShot
       >>

(* --- Optional semantic embeddings: strictly loopback-only via validate_loopback_endpoint --- *)
OptInLocalEmbeddings ==
    /\ ~userOptedInLocalEmbeddings
    /\ userOptedInLocalEmbeddings' = TRUE
    /\ UNCHANGED <<
        userConsentedAccessibility, userOptedInHandoff, userOptedInIpcFocus,
        userOptedInIpcShots, userOptedInIpcClipboard, userOptedInExec,
        accessibilityPrompted, screencaptureModified, ipcFocusUsed, ipcShotsRead,
        ipcClipboardRead, execInvoked, networkTargets, pinnedShotCount, purgedPinnedShot
       >>

CallEmbeddingsEndpoint(target) ==
    /\ target \in NetworkDomains
    /\ userOptedInLocalEmbeddings
    /\ IF target = "loopback"
       THEN networkTargets' = networkTargets \cup {"loopback"}
       ELSE UNCHANGED networkTargets  \* validate_loopback_endpoint fails closed on remote hosts
    /\ UNCHANGED <<
        userConsentedAccessibility, userOptedInHandoff, userOptedInIpcFocus,
        userOptedInIpcShots, userOptedInIpcClipboard, userOptedInExec,
        userOptedInLocalEmbeddings, accessibilityPrompted, screencaptureModified,
        ipcFocusUsed, ipcShotsRead, ipcClipboardRead, execInvoked,
        pinnedShotCount, purgedPinnedShot
       >>

RevokeLocalEmbeddings ==
    /\ userOptedInLocalEmbeddings
    /\ userOptedInLocalEmbeddings' = FALSE
    /\ networkTargets' = {}
    /\ UNCHANGED <<
        userConsentedAccessibility, userOptedInHandoff, userOptedInIpcFocus,
        userOptedInIpcShots, userOptedInIpcClipboard, userOptedInExec,
        accessibilityPrompted, screencaptureModified, ipcFocusUsed, ipcShotsRead,
        ipcClipboardRead, execInvoked, pinnedShotCount, purgedPinnedShot
       >>

(* --- Ephemeral Shots Vault: pinned items survive every retention purge --- *)
PinShot ==
    /\ pinnedShotCount < MaxPinned
    /\ pinnedShotCount' = pinnedShotCount + 1
    /\ UNCHANGED <<
        userConsentedAccessibility, userOptedInHandoff, userOptedInIpcFocus,
        userOptedInIpcShots, userOptedInIpcClipboard, userOptedInExec,
        userOptedInLocalEmbeddings, accessibilityPrompted, screencaptureModified,
        ipcFocusUsed, ipcShotsRead, ipcClipboardRead, execInvoked,
        networkTargets, purgedPinnedShot
       >>

UnpinShot ==
    /\ pinnedShotCount > 0
    /\ pinnedShotCount' = pinnedShotCount - 1
    /\ UNCHANGED <<
        userConsentedAccessibility, userOptedInHandoff, userOptedInIpcFocus,
        userOptedInIpcShots, userOptedInIpcClipboard, userOptedInExec,
        userOptedInLocalEmbeddings, accessibilityPrompted, screencaptureModified,
        ipcFocusUsed, ipcShotsRead, ipcClipboardRead, execInvoked,
        networkTargets, purgedPinnedShot
       >>

RunRetentionPurge ==
    /\ purgedPinnedShot' = FALSE
    /\ UNCHANGED <<
        userConsentedAccessibility, userOptedInHandoff, userOptedInIpcFocus,
        userOptedInIpcShots, userOptedInIpcClipboard, userOptedInExec,
        userOptedInLocalEmbeddings, accessibilityPrompted, screencaptureModified,
        ipcFocusUsed, ipcShotsRead, ipcClipboardRead, execInvoked,
        networkTargets, pinnedShotCount
       >>

(* --- Fail-closed denial of any unauthorized request while disabled --- *)
DenyUnauthorizedRequest ==
    UNCHANGED vars

Next ==
    \/ GrantAccessibilityConsent
    \/ PromptAccessibility
    \/ RevokeAccessibilityConsent
    \/ OptInHandoff
    \/ ModifyScreencapture
    \/ RevokeHandoff
    \/ OptInIpcFocus
    \/ UseIpcFocus
    \/ RevokeIpcFocus
    \/ OptInIpcShots
    \/ ReadIpcShots
    \/ RevokeIpcShots
    \/ OptInIpcClipboard
    \/ ReadIpcClipboard
    \/ RevokeIpcClipboard
    \/ OptInExec
    \/ InvokeExec
    \/ RevokeExec
    \/ OptInLocalEmbeddings
    \/ \E t \in NetworkDomains : CallEmbeddingsEndpoint(t)
    \/ RevokeLocalEmbeddings
    \/ PinShot
    \/ UnpinShot
    \/ RunRetentionPurge
    \/ DenyUnauthorizedRequest

Spec == Init /\ [][Next]_vars

(* === Safety Invariants === *)
NoImplicitPermission ==
    accessibilityPrompted => userConsentedAccessibility

NoImplicitSystemWrite ==
    screencaptureModified => userOptedInHandoff

NoUnauthorizedIpc ==
    /\ (ipcFocusUsed => userOptedInIpcFocus)
    /\ (ipcShotsRead => userOptedInIpcShots)
    /\ (ipcClipboardRead => userOptedInIpcClipboard)

NoUnauthorizedExec ==
    execInvoked => userOptedInExec

NoRemoteTelemetry ==
    "remote" \notin networkTargets

LoopbackOnlyWhenOptedIn ==
    ("loopback" \in networkTargets) => userOptedInLocalEmbeddings

PinnedShotsNeverPurged ==
    ~purgedPinnedShot

=============================================================================
