import unittest
from fauna_aggression import aggression_evidence, merge_evidence

class FaunaAggressionTests(unittest.TestCase):
    def test_aggressive_components_and_fields(self):
        e = aggression_evidence({
            "AggressiveWhenSeeTarget": {"aggressionPerSecond": 0.5, "aggressionThreshold": 1},
            "ReaperMeleeAttack": {"biteDamage": 80},
            "AttackCyclops": {},
        })
        self.assertTrue(e["hostile"])
        self.assertEqual(e["targets"], ["cyclops", "target"])
        self.assertEqual(e["fields"]["ReaperMeleeAttack"]["biteDamage"], 80)

    def test_melee_alone_is_not_hostile(self):
        e = aggression_evidence({"SeaTreaderMeleeAttack": {"biteDamage": 10}})
        self.assertFalse(e["hostile"])

    def test_retaliatory_only(self):
        e = aggression_evidence({"AggressiveOnDamage": {"aggressionDamageScalar": 2}})
        self.assertFalse(e["hostile"]); self.assertTrue(e["defensive"]); self.assertTrue(e["retaliatory_only"])

    def test_curve_points(self):
        doc = {"WarperMeleeAttack": ["\tAnimationCurve attackDamage\n\t\tfloat time = 0\n\t\tfloat value = 10\n\t\tfloat time = 1\n\t\tfloat value = 40\n"]}
        e = aggression_evidence({"AggressiveWhenSeePlayer": {}}, doc)
        self.assertEqual(e["curves"]["WarperMeleeAttack"]["attackDamage"], [[0.0,10.0],[1.0,40.0]])

    def test_merge(self):
        m = merge_evidence([aggression_evidence({"AggressiveOnDamage":{}}),
                            aggression_evidence({"AggressiveToPilotingVehicle":{}})])
        self.assertEqual(m["targets"], ["attacker","vehicle"])
        self.assertTrue(m["hostile"]); self.assertFalse(m["defensive"]); self.assertFalse(m["retaliatory_only"])

if __name__ == "__main__":
    unittest.main()
