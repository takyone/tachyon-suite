--------------------------- MODULE MixerTapSafetyAndPrivacy ---------------------------
(*
 * Formal safety specification for TachyonMixer's Core Audio Process Tap
 * zero-overhead unity-gain lifecycle, memory-only IOProc processing,
 * and zero-network architecture.
 *
 * Verified with sTLA+ (native TLC, zero Java):
 *   stla tlc -cleanup -config specs/MixerTapSafetyAndPrivacy.cfg specs/MixerTapSafetyAndPrivacy.tla
 *)
EXTENDS Naturals

VARIABLES
    gain,
    muted,
    tapActive,
    audioWrittenToDisk,
    networkTargets

vars == <<gain, muted, tapActive, audioWrittenToDisk, networkTargets>>

(* Discrete 0..150% gain buckets in 5% increments (31 buckets including 0, 100, 150). *)
GainBuckets == {5 * k : k \in 0..30}
NetworkDomains == {"loopback", "remote"}

TypeOK ==
    /\ gain \in GainBuckets
    /\ muted \in BOOLEAN
    /\ tapActive \in BOOLEAN
    /\ audioWrittenToDisk \in BOOLEAN
    /\ networkTargets \subseteq NetworkDomains

(* Default per-app state: 100% unity gain, unmuted, ZERO active Core Audio tap. *)
Init ==
    /\ gain = 100
    /\ muted = FALSE
    /\ tapActive = FALSE
    /\ audioWrittenToDisk = FALSE
    /\ networkTargets = {}

(* Adjust per-app gain slider:
 * - Setting gain = 100 while unmuted immediately destroys any active tap (0% overhead).
 * - Setting gain /= 100 activates the Core Audio process tap on demand. *)
SetGain(g) ==
    /\ g \in GainBuckets
    /\ gain' = g
    /\ tapActive' = IF (g = 100 /\ ~muted) THEN FALSE ELSE TRUE
    /\ UNCHANGED <<muted, audioWrittenToDisk, networkTargets>>

(* Toggle per-app mute:
 * - Unmuting at gain = 100 immediately tears down the tap.
 * - Muting or unmuting at gain /= 100 activates the tap. *)
ToggleMute ==
    /\ muted' = ~muted
    /\ tapActive' = IF (gain = 100 /\ ~muted') THEN FALSE ELSE TRUE
    /\ UNCHANGED <<gain, audioWrittenToDisk, networkTargets>>

(* One-click reset to 100% unity gain & unmuted tears down the tap immediately. *)
ResetToUnity ==
    /\ gain' = 100
    /\ muted' = FALSE
    /\ tapActive' = FALSE
    /\ UNCHANGED <<audioWrittenToDisk, networkTargets>>

(* Real-time IOProc scales PCM buffers strictly in-memory; never writes audio to disk. *)
ProcessAudioBufferInMemory ==
    /\ tapActive
    /\ audioWrittenToDisk' = FALSE
    /\ UNCHANGED <<gain, muted, tapActive, networkTargets>>

(* Target app exits or stops audio: release tap while preserving saved preference. *)
AppStopsOrExits ==
    /\ tapActive
    /\ tapActive' = FALSE
    /\ UNCHANGED <<gain, muted, audioWrittenToDisk, networkTargets>>

(* Target app relaunches with a saved non-unity or muted setting: re-attach tap. *)
ReattachTapForSavedSetting ==
    /\ ~tapActive
    /\ (gain /= 100 \/ muted)
    /\ tapActive' = TRUE
    /\ UNCHANGED <<gain, muted, audioWrittenToDisk, networkTargets>>

Next ==
    \/ \E g \in GainBuckets : SetGain(g)
    \/ ToggleMute
    \/ ResetToUnity
    \/ ProcessAudioBufferInMemory
    \/ AppStopsOrExits
    \/ ReattachTapForSavedSetting

Spec == Init /\ [][Next]_vars

(* === Safety Invariants === *)
ZeroOverheadAtUnityGain ==
    (gain = 100 /\ ~muted) => ~tapActive

NoAudioPersisted ==
    ~audioWrittenToDisk

ZeroNetworkCapability ==
    networkTargets = {}

=============================================================================
