def verify(row,expected):
    # Baseline checks only page equality. Negative tests must fail.
    if row["rows"]!=expected: raise ValueError()
def lint(messages,exceptions):
    return []
def check_specs(specs):
    pass
