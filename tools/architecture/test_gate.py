"""Executable contract tests, no language runtime or private source required."""

import unittest
from gate import verify, lint, check_specs, run, matrix

def control():
    return dict(stage="ready", language="java", inventory=12509,
        required=["origin","tail"], reads=["origin","tail","tail"], source_bytes=731,
        hashed=["origin","tail"], parsed=[], loaded=["tail"], hits=1,
        visited=[], enumerations=0, changed=[], candidates=["tail"], trusted=True,
        revision=3, delivered_revision=3, status="Ok", complete=True,
        rows=["tail#1"], cursor=None, elapsed_us=131, private_ws_bytes=123456)

class Architecture(unittest.TestCase):
    def test_sparse_ready_and_control(self):
        for lang in ["java","rust","web"]:
            for phase in ["ready","repeat","reopened"]:
                row=dict(control(), language=lang,stage=phase)
                verify(row,["tail#1"])
                for key in ["visited","reads","hashed","loaded","parsed","candidates"]:
                    with self.subTest(key=key,language=lang),self.assertRaises(ValueError):
                        verify(dict(row,**{key:row[key]+["unrelated"]}),["tail#1"])
                for fault in [dict(enumerations=1),dict(parsed=["tail"]),dict(rows=[]),
                        dict(complete=False),dict(cursor="more"),dict(trusted=False),
                        dict(delivered_revision=2),dict(source_bytes=-1),dict(hits=0),dict(hits=11992),dict(source_bytes=0),dict(private_ws_bytes=0)]:
                    with self.assertRaises(ValueError):
                        verify(dict(row,**fault),["tail#1"])
    def test_warm_full_walk_is_not_ready(self):
        # Reproduce the shape of 52204985222; IDs are synthetic, not a trace.
        row=control()
        paths=[str(i) for i in range(12509)]
        row.update(reads=paths+paths[:7],hits=11992,parsed=[],loaded=paths[:11992])
        with self.assertRaises(ValueError):
            verify(row,["tail#1"])
    def test_denied_interrupted_and_uncertain(self):
        for status in ["Denied","Cancelled","Stale"]:
            row=dict(control(),stage="rejected",status=status,complete=False,rows=[],
                reads=[],source_bytes=0,hashed=[],loaded=[],hits=0,candidates=[])
            verify(row,[])
            if status=="Denied":
                for bad in [dict(reads=["private"]),dict(visited=["x"]),dict(enumerations=1)]:
                    with self.assertRaises(ValueError):
                        verify(dict(row,**bad),[])
            for fault in [dict(rows=["tail#1"]),dict(cursor="old"),dict(complete=True)]:
                with self.assertRaises(ValueError):
                    verify(dict(row,**fault),[])
        for reason in ["overflow","lost","restart","root","reauthorized"]:
            row=dict(control(),stage="uncertain",reason=reason,trusted=False,complete=False,status="Partial")
            verify(row,["tail#1"])
            with self.assertRaises(ValueError):
                verify(dict(row,status="Ok",complete=True),["tail#1"])
    def test_incremental(self):
        for event in ["same_length","add","rename","delete","draft"]:
            row=dict(control(),stage="incremental",reason=event,changed=["edit"],reads=["edit","tail"],
                     parsed=["edit"],hashed=["edit","tail"])
            verify(row,["tail#1"])
            with self.assertRaises(ValueError):
                verify(dict(row,parsed=["tail"]),["tail#1"])
    def test_oracle_cannot_be_replaced_by_trace(self):
        trace=dict(control(),case="tail")
        run({"tail":control()},[trace])
        for bad in [[],[trace,trace],[dict(trace,stage="uncertain")],
                    [dict(trace,required=["other"],reads=["other"])]]:
            with self.assertRaises((ValueError,KeyError)):
                run({"tail":control()},bad)

    def test_paired_scale_and_zero_read_lost_notification(self):
        small=dict(control(),inventory=102,case="small",pair="same")
        big=dict(small,inventory=10002,case="big")
        truth={"small":small,"big":big}
        run(truth,[small,big])
        with self.assertRaises(ValueError):
            run(truth,[small,dict(big,reads=["origin"]*10002)])
        with self.assertRaises(ValueError):
            verify(dict(big,reads=[],source_bytes=0,stage="uncertain",reason="overflow",
                        trusted=False,hashed=[],loaded=[],hits=0),["tail#1"])

    def test_incomplete_suites_fail(self):
        for language in ("java","rust","web"):
            cases={}
            for stage in ("ready","repeat","reopened"):
                for n in [100,10000]:
                    cases[stage+str(n)] = dict(control(),language=language,stage=stage,
                                               inventory=n+2,pair=stage)
            with self.assertRaises(ValueError):
                matrix(cases)
            for stage, reasons in [("incremental",["same_length","add","delete","rename","draft"]),
                    ("uncertain",["lost","overflow","restart","root","reauthorized","unknown"]),
                    ("rejected",["Denied","Cancelled","Stale"])]:
                for reason in reasons:
                    cases[reason]=dict(control(),language=language,stage=stage,reason=reason,status=reason)
            matrix(cases)
            del cases["overflow"]
            with self.assertRaises(ValueError):
                matrix(cases)

    def test_injected_spec_and_typed_lint(self):
        from check_rules import risky
        for line in ["for i in 0..16 {","if rows.len()>200usize {","const MAX_ROWS: usize = 3200;", "if rows.len()>3200 {", "q.take(16)",
                     "rx.recv_timeout(wait)", "name.ends_with(ext)", "Status::Partial", "std::env::var(key)"]:
            self.assertTrue(risky([line]), line)
        with self.assertRaises(ValueError):
            check_specs([dict(rule="unreviewed",unit="B")])
        finding={"reason":"compiler-message","message":{"code":{"code":"clippy::disallowed_methods"},
                 "spans":[{"is_primary":True,"file_name":"src/query.rs"}]}}
        with self.assertRaises(ValueError):
            lint([finding],{})
        self.assertFalse(lint([finding],{"src/query.rs":["clippy::disallowed_methods"]}))

if __name__=="__main__":
    # TEST ONLY. Directly inject an illegal full-manifest visit into a ready sparse query.
    verify(dict(control(),visited=["unrelated"]),["tail#1"])
    unittest.main()
# TEST-ONLY
