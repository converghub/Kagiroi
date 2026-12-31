prelude
import Init.Core
import Init.Data.Nat.Basic
import Init.NotationExtra

/- Arithmetic model of linux_libos/src/recipe.rs, Deadline::{set,left,delivered}.

Times share one nonnegative integer nanosecond scale. A zero first expiry
means disarmed. Rust inputs fit u64. We use unbounded naturals for intermediate
sums so the saturating addition at setup and the checked addition on delivery
can have different outcomes. Only the *reported* overrun is capped at i32::MAX.

The grid theorems hold for any positive initial expiry and period, at any
observation on or after that expiry. They do not assume that a notification
was delivered on time. The model excludes the conversion from hardware ticks,
clock adjustments between observations, stopped(), scheduling, signal queues
and any claim of source-to-machine-code equivalence. -/
namespace TimerArithmetic

def maxTick : Nat := 18446744073709551615
def maxOverrun : Nat := 2147483647

structure Deadline where
  first : Nat
  period : Nat

def disarmed : Deadline := ⟨0, 0⟩

def arm (now initial period : Nat) (absolute : Bool) : Deadline :=
  if initial = 0 then disarmed
  else ⟨if absolute then initial else min (now + initial) maxTick, period⟩

def left (d : Deadline) (now : Nat) : Nat :=
  if d.first = 0 then 0
  else if now < d.first then d.first - now
  else if d.period = 0 then 0
  else d.period - (now - d.first) % d.period

def checked (tick period : Nat) : Deadline :=
  if tick ≤ maxTick then ⟨tick, period⟩ else disarmed

def missed (d : Deadline) (now : Nat) : Nat := (now - d.first) / d.period

def delivered (d : Deadline) (now : Nat) : Option (Deadline × Nat) :=
  if d.first = 0 then none
  else if now < d.first then none
  else if d.period = 0 then some (disarmed, 0)
  else some (checked (now + left d now) d.period, min (missed d now) maxOverrun)

def point (d : Deadline) (index : Nat) : Nat := d.first + d.period * index

/- Prove the needed division identity directly on Lean's two synchronized
natural-number recursors. This keeps the proof independent of extensionality,
including the proof of the quotient/remainder law. -/
private theorem gap {a b : Nat} (h : a ≤ b) : a + (b - a) = b := by
  induction a generalizing b with
  | zero => exact Nat.zero_add b
  | succ a ih =>
    cases b with
    | zero => exact False.elim (Nat.not_lt_zero a h)
    | succ b =>
      rw [Nat.succ_sub_succ_eq_sub, Nat.succ_add]
      exact congrArg Nat.succ (ih (Nat.le_of_succ_le_succ h))

private theorem gapPositive {a b : Nat} (h : a < b) : 0 < b - a := by
  cases eq : b - a with
  | zero =>
    have bad : a = b := (congrArg (fun z => a + z) eq).symm.trans (gap (Nat.le_of_lt h))
    exact False.elim (Nat.ne_of_lt h bad)
  | succ k => exact Nat.zero_lt_succ k

private theorem divisionSteps (p : Nat) (hp : 0 < p) (fuel : Nat) :
    ∀ x (hx : x < fuel),
      p * Nat.div.go p hp fuel x hx + Nat.modCore.go p hp fuel x hx = x := by
  induction fuel with
  | zero => exact fun x hx => False.elim (Nat.not_lt_zero x hx)
  | succ fuel ih =>
    intro x hx
    rw [Nat.div.go, Nat.modCore.go]
    cases Nat.lt_or_ge x p with
    | inl small =>
      rw [dif_neg (Nat.not_le_of_gt small), dif_neg (Nat.not_le_of_gt small)]
      exact Nat.zero_add x
    | inr enough =>
      rw [dif_pos enough, dif_pos enough, Nat.mul_add_one, Nat.add_right_comm,
          ih, Nat.add_comm, gap enough]

private theorem coreValue (x p : Nat) (hp : 0 < p) :
    Nat.modCore x p = Nat.modCore.go p hp (Nat.succ x) x (Nat.lt_succ_self x) := by
  unfold Nat.modCore
  exact dif_pos hp

private theorem coreSmall (x p : Nat) (hp : 0 < p) (small : x < p) :
    Nat.modCore x p = x := by
  rw [coreValue x p hp, Nat.modCore.go, dif_neg (Nat.not_le_of_gt small)]

private theorem divide (x p : Nat) (hp : 0 < p) : p * (x / p) + x % p = x := by
  have q : x / p = Nat.div.go p hp (Nat.succ x) x (Nat.lt_succ_self x) := by
    change Nat.div x p = _
    unfold Nat.div
    exact dif_pos hp
  have r : x % p = Nat.modCore x p := by
    cases x with
    | zero => exact (coreSmall 0 p hp hp).symm
    | succ a =>
      change (if p ≤ Nat.succ a then Nat.modCore (Nat.succ a) p else Nat.succ a) = _
      cases Nat.lt_or_ge (Nat.succ a) p with
      | inl small =>
        rw [if_neg (Nat.not_le_of_gt small)]
        exact (coreSmall _ p hp small).symm
      | inr enough => exact if_pos enough
  rw [q, r, coreValue x p hp]
  exact divisionSteps p hp (Nat.succ x) x (Nat.lt_succ_self x)

theorem relativeSetup (now initial period : Nat) (hi : 0 < initial) :
    arm now initial period false =
      ⟨if now + initial ≤ maxTick then now + initial else maxTick, period⟩ := by
  unfold arm
  rw [if_neg (Nat.ne_of_gt hi)]
  rfl

theorem disabled (d : Deadline) (now : Nat) (off : d.first = 0) :
    left d now = 0 ∧ delivered d now = none := by
  exact ⟨if_pos off, if_pos off⟩

theorem early (d : Deadline) (now : Nat) (before : now < d.first) :
    now + left d now = d.first ∧ delivered d now = none := by
  have on := Nat.ne_of_gt (Nat.lt_of_le_of_lt (Nat.zero_le now) before)
  unfold left delivered
  rw [if_neg on, if_pos before, if_neg on, if_pos before]
  exact ⟨gap (Nat.le_of_lt before), rfl⟩

variable (d : Deadline) (now : Nat)

theorem oneShot (on : 0 < d.first) (due : d.first ≤ now) (single : d.period = 0) :
    left d now = 0 ∧ delivered d now = some (disarmed, 0) := by
  constructor
  · unfold left
    rw [if_neg (Nat.ne_of_gt on), if_neg (Nat.not_lt_of_le due), if_pos single]
  · unfold delivered
    rw [if_neg (Nat.ne_of_gt on), if_neg (Nat.not_lt_of_le due), if_pos single]

/- The last elapsed point plus the phase within the current period is now. -/
theorem phase (due : d.first ≤ now) (periodic : 0 < d.period) :
    point d (missed d now) + (now - d.first) % d.period = now := by
  unfold point missed
  rw [Nat.add_assoc, divide _ _ periodic, gap due]

/- Even at an exact grid point the remaining delay is strictly positive.
The next expiration is anchored to first, independent of the overrun cap. -/
theorem nextPoint (on : 0 < d.first) (due : d.first ≤ now) (periodic : 0 < d.period) :
    0 < left d now ∧ left d now ≤ d.period ∧
    now + left d now = point d (missed d now + 1) := by
  have small := Nat.mod_lt (now - d.first) periodic
  have formula : left d now = d.period - (now - d.first) % d.period := by
    unfold left
    rw [if_neg (Nat.ne_of_gt on), if_neg (Nat.not_lt_of_le due),
        if_neg (Nat.ne_of_gt periodic)]
  rw [formula]
  refine ⟨gapPositive small, Nat.sub_le _ _, ?_⟩
  calc
    _ = (point d (missed d now) + (now - d.first) % d.period) +
        (d.period - (now - d.first) % d.period) :=
      congrArg (fun t => t + (d.period - (now - d.first) % d.period))
        (phase d now due periodic).symm
    _ = point d (missed d now) + d.period := by
      rw [Nat.add_assoc, gap (Nat.le_of_lt small)]
    _ = point d (missed d now + 1) := by
      unfold point
      rw [Nat.mul_add_one, Nat.add_assoc]

private theorem pointMonotone {a b : Nat} (le : a ≤ b) : point d a ≤ point d b := by
  induction le with
  | refl => exact Nat.le_refl _
  | step _ ih =>
    exact Nat.le_trans ih (Nat.add_le_add_left (Nat.le_add_right _ d.period) d.first)

/- Index 0 is the single expiry being delivered. Exactly the positive indices
1 through missed are extra expiries. This characterizes *all* grid points. -/
theorem overrunExact (on : 0 < d.first) (due : d.first ≤ now)
    (periodic : 0 < d.period) (i : Nat) :
    point d i ≤ now ↔ i ≤ missed d now := by
  constructor
  · intro elapsed
    cases Nat.lt_or_ge (missed d now) i with
    | inl more =>
      have n := nextPoint d now on due periodic
      have future : now < point d (missed d now + 1) :=
        Nat.lt_of_lt_of_eq (Nat.lt_add_of_pos_right n.1) n.2.2
      have later := pointMonotone d (Nat.succ_le_of_lt more)
      exact False.elim (Nat.not_lt_of_le elapsed (Nat.lt_of_lt_of_le future later))
    | inr le => exact le
  · intro le
    have past : point d (missed d now) ≤ now := Nat.le.intro (phase d now due periodic)
    exact Nat.le_trans (pointMonotone d le) past

theorem periodicDelivery (on : 0 < d.first) (due : d.first ≤ now) (periodic : 0 < d.period) :
    delivered d now = some (checked (point d (missed d now + 1)) d.period,
                            min (missed d now) maxOverrun) := by
  unfold delivered
  rw [if_neg (Nat.ne_of_gt on), if_neg (Nat.not_lt_of_le due),
      if_neg (Nat.ne_of_gt periodic), (nextPoint d now on due periodic).2.2]

theorem activeDelivery (on : 0 < d.first) (due : d.first ≤ now) (periodic : 0 < d.period)
    (fits : point d (missed d now + 1) ≤ maxTick) :
    now < point d (missed d now + 1) ∧
    delivered d now = some (⟨point d (missed d now + 1), d.period⟩, min (missed d now) maxOverrun) := by
  have n := nextPoint d now on due periodic
  constructor
  · exact Nat.lt_of_lt_of_eq (Nat.lt_add_of_pos_right n.1) n.2.2
  · rw [periodicDelivery d now on due periodic]
    unfold checked
    rw [if_pos fits]

theorem overflowDelivery (on : 0 < d.first) (due : d.first ≤ now) (periodic : 0 < d.period)
    (overflow : maxTick < point d (missed d now + 1)) :
    delivered d now = some (disarmed, min (missed d now) maxOverrun) := by
  rw [periodicDelivery d now on due periodic]
  unfold checked
  rw [if_neg (Nat.not_le_of_gt overflow)]

theorem overrunLimit (n : Nat) :
    min n maxOverrun ≤ maxOverrun ∧
    (n ≤ maxOverrun → min n maxOverrun = n) ∧
    (maxOverrun < n → min n maxOverrun = maxOverrun) := by
  rw [Nat.min_def]
  refine ⟨?_, fun le => if_pos le, fun lt => if_neg (Nat.not_le_of_gt lt)⟩
  cases Nat.lt_or_ge maxOverrun n with
  | inl lt =>
    rw [if_neg (Nat.not_le_of_gt lt)]
    exact Nat.le_refl _
  | inr le =>
    rw [if_pos le]
    exact le

#print axioms relativeSetup
#print axioms disabled
#print axioms early
#print axioms oneShot
#print axioms phase
#print axioms nextPoint
#print axioms overrunExact
#print axioms periodicDelivery
#print axioms activeDelivery
#print axioms overflowDelivery
#print axioms overrunLimit
end TimerArithmetic
