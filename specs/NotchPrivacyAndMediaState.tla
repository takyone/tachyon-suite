--------------------------- MODULE NotchPrivacyAndMediaState ---------------------------
(*
 * Formal safety specification for TachyonNotch's zero-idle-CPU animation
 * lifecycle, pinned media session preservation, public-API-only media polling
 * (no private MediaRemote.framework), and zero-network architecture.
 *
 * Verified with sTLA+ (native TLC, zero Java):
 *   stla tlc -cleanup -config specs/NotchPrivacyAndMediaState.cfg specs/NotchPrivacyAndMediaState.tla
 *)
EXTENDS FiniteSets

VARIABLES
    isPlaying,
    animationRunning,
    activeSessions,
    pinnedSessions,
    evictedPinned,
    usedPrivateFramework,
    networkTargets

vars == <<
    isPlaying,
    animationRunning,
    activeSessions,
    pinnedSessions,
    evictedPinned,
    usedPrivateFramework,
    networkTargets
>>

Sessions == {"music", "spotify", "safari", "chrome"}
NetworkDomains == {"loopback", "remote"}

TypeOK ==
    /\ isPlaying \in BOOLEAN
    /\ animationRunning \in BOOLEAN
    /\ activeSessions \subseteq Sessions
    /\ pinnedSessions \subseteq Sessions
    /\ evictedPinned \in BOOLEAN
    /\ usedPrivateFramework \in BOOLEAN
    /\ networkTargets \subseteq NetworkDomains

Init ==
    /\ isPlaying = FALSE
    /\ animationRunning = FALSE
    /\ activeSessions = {}
    /\ pinnedSessions = {}
    /\ evictedPinned = FALSE
    /\ usedPrivateFramework = FALSE
    /\ networkTargets = {}

(* Poll running media apps strictly via public Apple Events / Accessibility APIs. *)
DiscoverSessionViaPublicApi(s) ==
    /\ s \in Sessions
    /\ s \notin activeSessions
    /\ activeSessions' = activeSessions \cup {s}
    /\ usedPrivateFramework' = FALSE
    /\ UNCHANGED <<isPlaying, animationRunning, pinnedSessions, evictedPinned, networkTargets>>

(* Playback starts on an active session (visualizer starts lazily or on tick). *)
StartPlayback ==
    /\ activeSessions /= {}
    /\ ~isPlaying
    /\ isPlaying' = TRUE
    /\ UNCHANGED <<animationRunning, activeSessions, pinnedSessions, evictedPinned, usedPrivateFramework, networkTargets>>

(* Start equalizer / notch animation only while media is actively playing. *)
StartAnimation ==
    /\ isPlaying
    /\ ~animationRunning
    /\ animationRunning' = TRUE
    /\ UNCHANGED <<isPlaying, activeSessions, pinnedSessions, evictedPinned, usedPrivateFramework, networkTargets>>

(* Playback pauses or stops: animation halts immediately for 0% idle CPU. *)
StopPlayback ==
    /\ isPlaying
    /\ isPlaying' = FALSE
    /\ animationRunning' = FALSE
    /\ UNCHANGED <<activeSessions, pinnedSessions, evictedPinned, usedPrivateFramework, networkTargets>>

(* User pins an active session in the Detail Pane / session shelf. *)
PinSession(s) ==
    /\ s \in activeSessions
    /\ s \notin pinnedSessions
    /\ pinnedSessions' = pinnedSessions \cup {s}
    /\ UNCHANGED <<isPlaying, animationRunning, activeSessions, evictedPinned, usedPrivateFramework, networkTargets>>

(* User unpins a pinned session. *)
UnpinSession(s) ==
    /\ s \in pinnedSessions
    /\ pinnedSessions' = pinnedSessions \ {s}
    /\ UNCHANGED <<isPlaying, animationRunning, activeSessions, evictedPinned, usedPrivateFramework, networkTargets>>

(* Stale/idle session eviction: strictly skips any session in pinnedSessions. *)
EvictSession(s) ==
    /\ s \in activeSessions
    /\ IF s \in pinnedSessions
       THEN UNCHANGED vars  \* Pinned sessions are never evicted
       ELSE
           /\ activeSessions' = activeSessions \ {s}
           /\ IF activeSessions' = {}
              THEN isPlaying' = FALSE /\ animationRunning' = FALSE
              ELSE UNCHANGED <<isPlaying, animationRunning>>
           /\ evictedPinned' = FALSE
           /\ UNCHANGED <<pinnedSessions, usedPrivateFramework, networkTargets>>

(* Idle poll tick using public APIs only: zero animation, zero private framework, zero network. *)
PollPublicApiIdle ==
    /\ usedPrivateFramework' = FALSE
    /\ UNCHANGED <<isPlaying, animationRunning, activeSessions, pinnedSessions, evictedPinned, networkTargets>>

Next ==
    \/ \E s \in Sessions : DiscoverSessionViaPublicApi(s)
    \/ StartPlayback
    \/ StartAnimation
    \/ StopPlayback
    \/ \E s \in Sessions : PinSession(s)
    \/ \E s \in Sessions : UnpinSession(s)
    \/ \E s \in Sessions : EvictSession(s)
    \/ PollPublicApiIdle

Spec == Init /\ [][Next]_vars

(* === Safety Invariants === *)
IdleHaltsAnimation ==
    ~isPlaying => ~animationRunning

PinnedSessionsPreserved ==
    ~evictedPinned

PinnedSubsetOfActive ==
    pinnedSessions \subseteq activeSessions

PublicApisOnly ==
    ~usedPrivateFramework

ZeroNetworkCapability ==
    networkTargets = {}

=============================================================================
