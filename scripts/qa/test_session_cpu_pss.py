from unittest import TestCase, main

from session_cpu_pss import parse_pss, parse_stat, summarize


class SampleTests(TestCase):
    def test_stat_command_with_nested_delimiters(self):
        fields = ["S"] + ["0"] * 21
        fields[11], fields[12], fields[19] = "15", "8", "1776"
        self.assertEqual(parse_stat("44 (x ) closes (twice)) " + " ".join(fields)), (1776, 23))

    def test_exact_pss_ignores_rss_and_pss_dirty(self):
        self.assertEqual(parse_pss("Rss: 250 kB\nPss: 92 kB\nPss_Dirty: 60 kB\n"), 92)
        with self.assertRaises(ValueError):
            parse_pss("Rss: 250 kB\n")

    def test_clock_normalization_and_pss(self):
        got = summarize([(1, {7:(18,100,20),9:(15,400,40)}),
                         (3, {7:(18,140,21),9:(15,450,None)}),
                         (5, {7:(18,200,30),9:(15,500,40)})], 100)
        self.assertEqual(got["cpu_percent_of_one_core_total"], 50)
        self.assertEqual(got["pss_complete_samples"], 2)
        self.assertEqual(got["pss_kib_total_median"], 65)
        self.assertEqual(got["pss_kib_total_peak"], 70)

    def test_refuses_pid_reuse(self):
        with self.assertRaises(ValueError):
            summarize([(1,{7:(18,100,20)}),(3,{7:(20,120,21)})],100)

    def test_unavailable_pss_is_not_zero(self):
        got = summarize([(1,{7:(18,100,None)}),(3,{7:(18,120,None)})],100)
        self.assertIsNone(got["pss_kib_total_median"])
        self.assertEqual(got["pss_complete_samples"],0)


if __name__ == "__main__":
    main()
