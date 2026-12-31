--------------------------- MODULE BarConsentAndBackup ---------------------------
(*
 * Formal safety specification for TachyonBar's explicit NSOpenPanel consent,
 * automatic pre-write backup of group.com.apple.controlcenter.plist,
 * self/essential-item hide protection, and zero-network architecture.
 *
 * Verified with sTLA+ (native TLC, zero Java):
 *   stla tlc -cleanup -config specs/BarConsentAndBackup.cfg specs/BarConsentAndBackup.tla
 *)
EXTENDS FiniteSets

VARIABLES
    userGrantedPlist,
    backupExists,
    plistModified,
    hiddenApps,
    networkTargets

vars == <<userGrantedPlist, backupExists, plistModified, hiddenApps, networkTargets>>

ProtectedApps == {"self", "essential"}
UserApps == {"browser", "chat", "cloud", "editor", "music", "vpn"}
AllApps == ProtectedApps \cup UserApps
NetworkDomains == {"loopback", "remote"}

TypeOK ==
    /\ userGrantedPlist \in BOOLEAN
    /\ backupExists \in BOOLEAN
    /\ plistModified \in BOOLEAN
    /\ hiddenApps \subseteq AllApps
    /\ networkTargets \subseteq NetworkDomains

Init ==
    /\ userGrantedPlist = FALSE
    /\ backupExists = FALSE
    /\ plistModified = FALSE
    /\ hiddenApps = {}
    /\ networkTargets = {}

(* User explicitly picks group.com.apple.controlcenter.plist via NSOpenPanel. *)
GrantPlistViaOpenPanel ==
    /\ ~userGrantedPlist
    /\ userGrantedPlist' = TRUE
    /\ UNCHANGED <<backupExists, plistModified, hiddenApps, networkTargets>>

(* Explicit or lazy automatic pre-write backup before any plist write. *)
CreatePreWriteBackup ==
    /\ userGrantedPlist
    /\ ~backupExists
    /\ backupExists' = TRUE
    /\ UNCHANGED <<userGrantedPlist, plistModified, hiddenApps, networkTargets>>

(* Attempt to hide an app: requires NSOpenPanel grant, ensures backup exists,
 * and strictly refuses to hide TachyonBar ("self") or "essential" system items. *)
HideApp(app) ==
    /\ app \in AllApps
    /\ IF ~userGrantedPlist \/ (app \in ProtectedApps)
       THEN UNCHANGED vars
       ELSE
           /\ backupExists' = TRUE
           /\ plistModified' = TRUE
           /\ hiddenApps' = hiddenApps \cup {app}
           /\ UNCHANGED <<userGrantedPlist, networkTargets>>

(* Unhide an individual hidden app. *)
UnhideApp(app) ==
    /\ userGrantedPlist
    /\ backupExists
    /\ app \in hiddenApps
    /\ hiddenApps' = hiddenApps \ {app}
    /\ plistModified' = TRUE
    /\ UNCHANGED <<userGrantedPlist, backupExists, networkTargets>>

(* One-click "Show All Hidden Apps" restores the plist cleanly from backup. *)
ShowAllHiddenApps ==
    /\ userGrantedPlist
    /\ backupExists
    /\ hiddenApps' = {}
    /\ plistModified' = FALSE
    /\ UNCHANGED <<userGrantedPlist, backupExists, networkTargets>>

(* Revoke plist bookmark after restoring defaults. *)
RevokePlistGrant ==
    /\ userGrantedPlist
    /\ userGrantedPlist' = FALSE
    /\ hiddenApps' = {}
    /\ plistModified' = FALSE
    /\ UNCHANGED <<backupExists, networkTargets>>

Next ==
    \/ GrantPlistViaOpenPanel
    \/ CreatePreWriteBackup
    \/ \E app \in AllApps : HideApp(app)
    \/ \E app \in AllApps : UnhideApp(app)
    \/ ShowAllHiddenApps
    \/ RevokePlistGrant

Spec == Init /\ [][Next]_vars

(* === Safety Invariants === *)
BackupBeforeModify ==
    plistModified => (userGrantedPlist /\ backupExists)

SelfAndSystemNeverHidden ==
    /\ "self" \notin hiddenApps
    /\ "essential" \notin hiddenApps

ZeroNetworkCapability ==
    networkTargets = {}

=============================================================================
