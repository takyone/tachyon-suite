------------------------- MODULE NotchAwakeAndScreenOff -------------------------
(*
 * Formal safety specification for TachyonNotch's Keep Awake (IOKit assertions),
 * immediate Screen-Off guard, low-battery suppression, timed expiry, app-quit
 * assertion cleanup, and closed-notch compact status priority.
 *
 * Verified with sTLA+ (native TLC, zero Java):
 *   stla tlc -cleanup -config specs/NotchAwakeAndScreenOff.cfg specs/NotchAwakeAndScreenOff.tla
 *)
EXTENDS Naturals

VARIABLES
    appRunning,
    allowDisplaySleep,
    autoAwakeDuringPomo,
    lowBatterySuppressed,
    awakeTimer,
    pomodoroRunning,
    timerRunning,
    heldAssertions,
    screenOffTriggered,
    compactDisplay

vars == <<
    appRunning,
    allowDisplaySleep,
    autoAwakeDuringPomo,
    lowBatterySuppressed,
    awakeTimer,
    pomodoroRunning,
    timerRunning,
    heldAssertions,
    screenOffTriggered,
    compactDisplay
>>

ActiveAwakeModes == {"unlimited", "t1", "t2"}
AwakeTimerModes == {"off"} \cup ActiveAwakeModes
CompactModes == {"none", "awake", "timer", "pomodoro"}

IsEffectivelyActive(running, suppressed, aTimer, pomo, autoPomo) ==
    running /\ ~suppressed /\ (aTimer /= "off" \/ (pomo /\ autoPomo))

(* 0 = none, 1 = PreventUserIdleSystemSleep only, 2 = system + display sleep prevented. *)
RequiredAssertions(running, suppressed, allowDisp, aTimer, pomo, autoPomo) ==
    IF ~IsEffectivelyActive(running, suppressed, aTimer, pomo, autoPomo)
    THEN 0
    ELSE IF allowDisp THEN 1 ELSE 2

(* Closed-notch priority order: Pomodoro > Timer > Awake > None. *)
ResolveCompact(running, suppressed, aTimer, pomo, autoPomo, timer) ==
    IF ~running THEN "none"
    ELSE IF pomo THEN "pomodoro"
    ELSE IF timer THEN "timer"
    ELSE IF IsEffectivelyActive(running, suppressed, aTimer, pomo, autoPomo) THEN "awake"
    ELSE "none"

EffectivelyActive ==
    IsEffectivelyActive(appRunning, lowBatterySuppressed, awakeTimer, pomodoroRunning, autoAwakeDuringPomo)

TypeOK ==
    /\ appRunning \in BOOLEAN
    /\ allowDisplaySleep \in BOOLEAN
    /\ autoAwakeDuringPomo \in BOOLEAN
    /\ lowBatterySuppressed \in BOOLEAN
    /\ awakeTimer \in AwakeTimerModes
    /\ pomodoroRunning \in BOOLEAN
    /\ timerRunning \in BOOLEAN
    /\ heldAssertions \in 0..2
    /\ screenOffTriggered \in BOOLEAN
    /\ compactDisplay \in CompactModes

Init ==
    /\ appRunning = TRUE
    /\ allowDisplaySleep = FALSE
    /\ autoAwakeDuringPomo = FALSE
    /\ lowBatterySuppressed = FALSE
    /\ awakeTimer = "off"
    /\ pomodoroRunning = FALSE
    /\ timerRunning = FALSE
    /\ heldAssertions = 0
    /\ screenOffTriggered = FALSE
    /\ compactDisplay = "none"

(* Toggle user preference "Allow Display Sleep"; turning it off clears display-sleep state. *)
ToggleAllowDisplaySleep ==
    /\ appRunning
    /\ allowDisplaySleep' = ~allowDisplaySleep
    /\ screenOffTriggered' = IF ~allowDisplaySleep THEN screenOffTriggered ELSE FALSE
    /\ heldAssertions' = RequiredAssertions(
            appRunning, lowBatterySuppressed, ~allowDisplaySleep,
            awakeTimer, pomodoroRunning, autoAwakeDuringPomo
       )
    /\ UNCHANGED <<appRunning, autoAwakeDuringPomo, lowBatterySuppressed, awakeTimer, pomodoroRunning, timerRunning, compactDisplay>>

(* Toggle automatic Keep Awake linkage during Pomodoro Focus sessions. *)
ToggleAutoAwakeDuringPomo ==
    /\ appRunning
    /\ autoAwakeDuringPomo' = ~autoAwakeDuringPomo
    /\ heldAssertions' = RequiredAssertions(
            appRunning, lowBatterySuppressed, allowDisplaySleep,
            awakeTimer, pomodoroRunning, ~autoAwakeDuringPomo
       )
    /\ compactDisplay' = ResolveCompact(
            appRunning, lowBatterySuppressed, awakeTimer,
            pomodoroRunning, ~autoAwakeDuringPomo, timerRunning
       )
    /\ UNCHANGED <<appRunning, allowDisplaySleep, lowBatterySuppressed, awakeTimer, pomodoroRunning, timerRunning, screenOffTriggered>>

(* User manually enables Keep Awake (unlimited or timed preset), clearing low-battery suppression. *)
EnableManualAwake(mode) ==
    /\ appRunning
    /\ mode \in ActiveAwakeModes
    /\ awakeTimer' = mode
    /\ lowBatterySuppressed' = FALSE
    /\ heldAssertions' = RequiredAssertions(
            appRunning, FALSE, allowDisplaySleep,
            mode, pomodoroRunning, autoAwakeDuringPomo
       )
    /\ compactDisplay' = ResolveCompact(
            appRunning, FALSE, mode,
            pomodoroRunning, autoAwakeDuringPomo, timerRunning
       )
    /\ UNCHANGED <<appRunning, allowDisplaySleep, autoAwakeDuringPomo, pomodoroRunning, timerRunning, screenOffTriggered>>

(* User manually disables Keep Awake. *)
DisableManualAwake ==
    /\ appRunning
    /\ awakeTimer /= "off"
    /\ awakeTimer' = "off"
    /\ heldAssertions' = RequiredAssertions(
            appRunning, lowBatterySuppressed, allowDisplaySleep,
            "off", pomodoroRunning, autoAwakeDuringPomo
       )
    /\ compactDisplay' = ResolveCompact(
            appRunning, lowBatterySuppressed, "off",
            pomodoroRunning, autoAwakeDuringPomo, timerRunning
       )
    /\ UNCHANGED <<appRunning, allowDisplaySleep, autoAwakeDuringPomo, lowBatterySuppressed, pomodoroRunning, timerRunning, screenOffTriggered>>

(* Timed Keep Awake countdown tick: reaching zero automatically releases assertions. *)
TickAwakeTimer ==
    /\ appRunning
    /\ ~lowBatterySuppressed
    /\ awakeTimer \in {"t1", "t2"}
    /\ awakeTimer' = IF awakeTimer = "t2" THEN "t1" ELSE "off"
    /\ heldAssertions' = RequiredAssertions(
            appRunning, lowBatterySuppressed, allowDisplaySleep,
            IF awakeTimer = "t2" THEN "t1" ELSE "off",
            pomodoroRunning, autoAwakeDuringPomo
       )
    /\ compactDisplay' = ResolveCompact(
            appRunning, lowBatterySuppressed,
            IF awakeTimer = "t2" THEN "t1" ELSE "off",
            pomodoroRunning, autoAwakeDuringPomo, timerRunning
       )
    /\ UNCHANGED <<appRunning, allowDisplaySleep, autoAwakeDuringPomo, lowBatterySuppressed, pomodoroRunning, timerRunning, screenOffTriggered>>

(* Immediate Screen-Off action: strictly refused unless allowDisplaySleep == TRUE. *)
AttemptScreenOff ==
    /\ appRunning
    /\ IF ~allowDisplaySleep
       THEN UNCHANGED vars
       ELSE
           /\ lowBatterySuppressed' = FALSE
           /\ awakeTimer' = IF awakeTimer = "off" THEN "unlimited" ELSE awakeTimer
           /\ screenOffTriggered' = TRUE
           /\ heldAssertions' = RequiredAssertions(
                    appRunning, FALSE, allowDisplaySleep,
                    IF awakeTimer = "off" THEN "unlimited" ELSE awakeTimer,
                    pomodoroRunning, autoAwakeDuringPomo
              )
           /\ compactDisplay' = ResolveCompact(
                    appRunning, FALSE,
                    IF awakeTimer = "off" THEN "unlimited" ELSE awakeTimer,
                    pomodoroRunning, autoAwakeDuringPomo, timerRunning
              )
           /\ UNCHANGED <<appRunning, allowDisplaySleep, autoAwakeDuringPomo, pomodoroRunning, timerRunning>>

(* Display wakes on user input. *)
WakeDisplay ==
    /\ appRunning
    /\ screenOffTriggered
    /\ screenOffTriggered' = FALSE
    /\ UNCHANGED <<appRunning, allowDisplaySleep, autoAwakeDuringPomo, lowBatterySuppressed, awakeTimer, pomodoroRunning, timerRunning, heldAssertions, compactDisplay>>

(* Battery drops at or below threshold (<= 20%): immediately releases all IOKit assertions. *)
EnterLowBattery ==
    /\ appRunning
    /\ ~lowBatterySuppressed
    /\ lowBatterySuppressed' = TRUE
    /\ awakeTimer' = "off"
    /\ heldAssertions' = 0
    /\ compactDisplay' = ResolveCompact(appRunning, TRUE, "off", pomodoroRunning, autoAwakeDuringPomo, timerRunning)
    /\ UNCHANGED <<appRunning, allowDisplaySleep, autoAwakeDuringPomo, pomodoroRunning, timerRunning, screenOffTriggered>>

(* AC power returns or battery rises above threshold: clears suppression and resyncs assertions. *)
ReturnToAcPower ==
    /\ appRunning
    /\ lowBatterySuppressed
    /\ lowBatterySuppressed' = FALSE
    /\ heldAssertions' = RequiredAssertions(appRunning, FALSE, allowDisplaySleep, awakeTimer, pomodoroRunning, autoAwakeDuringPomo)
    /\ compactDisplay' = ResolveCompact(appRunning, FALSE, awakeTimer, pomodoroRunning, autoAwakeDuringPomo, timerRunning)
    /\ UNCHANGED <<appRunning, allowDisplaySleep, autoAwakeDuringPomo, awakeTimer, pomodoroRunning, timerRunning, screenOffTriggered>>

(* Start or stop a Pomodoro Focus session. *)
TogglePomodoro ==
    /\ appRunning
    /\ pomodoroRunning' = ~pomodoroRunning
    /\ heldAssertions' = RequiredAssertions(
            appRunning, lowBatterySuppressed, allowDisplaySleep,
            awakeTimer, ~pomodoroRunning, autoAwakeDuringPomo
       )
    /\ compactDisplay' = ResolveCompact(
            appRunning, lowBatterySuppressed, awakeTimer,
            ~pomodoroRunning, autoAwakeDuringPomo, timerRunning
       )
    /\ UNCHANGED <<appRunning, allowDisplaySleep, autoAwakeDuringPomo, lowBatterySuppressed, awakeTimer, timerRunning, screenOffTriggered>>

(* Start or stop a standard countdown timer. *)
ToggleTimer ==
    /\ appRunning
    /\ timerRunning' = ~timerRunning
    /\ compactDisplay' = ResolveCompact(
            appRunning, lowBatterySuppressed, awakeTimer,
            pomodoroRunning, autoAwakeDuringPomo, ~timerRunning
       )
    /\ UNCHANGED <<appRunning, allowDisplaySleep, autoAwakeDuringPomo, lowBatterySuppressed, awakeTimer, pomodoroRunning, heldAssertions, screenOffTriggered>>

(* App terminates cleanly: releases every held IOKit assertion (zero leaks on quit). *)
QuitApp ==
    /\ appRunning
    /\ appRunning' = FALSE
    /\ awakeTimer' = "off"
    /\ pomodoroRunning' = FALSE
    /\ timerRunning' = FALSE
    /\ heldAssertions' = 0
    /\ screenOffTriggered' = FALSE
    /\ compactDisplay' = "none"
    /\ UNCHANGED <<allowDisplaySleep, autoAwakeDuringPomo, lowBatterySuppressed>>

(* App relaunches from clean inactive runtime state while preserving saved policy bits. *)
RelaunchApp ==
    /\ ~appRunning
    /\ appRunning' = TRUE
    /\ UNCHANGED <<allowDisplaySleep, autoAwakeDuringPomo, lowBatterySuppressed, awakeTimer, pomodoroRunning, timerRunning, heldAssertions, screenOffTriggered, compactDisplay>>

Next ==
    \/ ToggleAllowDisplaySleep
    \/ ToggleAutoAwakeDuringPomo
    \/ \E m \in ActiveAwakeModes : EnableManualAwake(m)
    \/ DisableManualAwake
    \/ TickAwakeTimer
    \/ AttemptScreenOff
    \/ WakeDisplay
    \/ EnterLowBattery
    \/ ReturnToAcPower
    \/ TogglePomodoro
    \/ ToggleTimer
    \/ QuitApp
    \/ RelaunchApp

Spec == Init /\ [][Next]_vars

(* === Safety Invariants === *)
DisplaySleepPolicyRespected ==
    ~allowDisplaySleep => ~screenOffTriggered

LowBatteryReleasesAssertions ==
    lowBatterySuppressed => (heldAssertions = 0)

QuitReleasesAllAssertions ==
    ~appRunning => (heldAssertions = 0)

AssertionsMatchActiveState ==
    /\ (heldAssertions > 0) <=> EffectivelyActive
    /\ (allowDisplaySleep /\ heldAssertions > 0) => (heldAssertions = 1)

CompactPriorityTotalOrder ==
    /\ (~appRunning => compactDisplay = "none")
    /\ ((appRunning /\ pomodoroRunning) => compactDisplay = "pomodoro")
    /\ ((appRunning /\ ~pomodoroRunning /\ timerRunning) => compactDisplay = "timer")
    /\ ((appRunning /\ ~pomodoroRunning /\ ~timerRunning /\ EffectivelyActive) => compactDisplay = "awake")
    /\ ((appRunning /\ ~pomodoroRunning /\ ~timerRunning /\ ~EffectivelyActive) => compactDisplay = "none")

=============================================================================
