# English spelling data

See [NOTICE](NOTICE), [SymSpell-LICENSE](SymSpell-LICENSE) and
[SCOWL-LICENSE](SCOWL-LICENSE) for provenance and licenses.

To rebuild from this directory with GNU tools, run

```sh
curl -fsSL https://raw.githubusercontent.com/wolfgarbe/SymSpell/91fe939e9c1259813ee817e95239629c5badf8ec/SymSpell/frequency_dictionary_en_82_765.txt |
  sed '1s/^\xEF\xBB\xBF//' | LC_ALL=C sort -k2,2nr -s |
  awk '$1 ~ /^[a-z][a-z\047]+$/ && !seen[$1]++ {print $1}' | gzip -9n > en.gz
```
