# Formula scoreboard

<!-- Written by tools/scoreboard/render.py. Do not edit by hand. -->

This page checks every function in the sheet engine (IronCalc 0.9.1, with our local patches)
against expected results. The expected results come from the public function reference or
from an independent calculation. They never come from our own engine.

A pass covers the listed inputs only. It does not prove that a function is right for every input.

## Totals

| What | Count |
|---|---:|
| Function names the engine knows | 574 |
| Functions it calculates | 546 |
| Functions: pass | 536 |
| Functions: fail | 0 |
| Functions: known-gap | 1 |
| Functions: disputed-only | 3 |
| Functions: stub | 0 |
| Functions: volatile | 5 |
| Functions: untested | 1 |
| Functions: not-available | 28 |
| Verified cases that pass | 2395 of 2395 |
| Disputed cases (not counted) | 36 |
| Known gaps (not counted) | 1 |

What each state means:

- **pass**: Every verified case gives the expected result.
- **fail**: At least one verified case gives another result.
- **known-gap**: Every verified case passes, but for one input or more the result differs and we know why. Those cases are listed below.
- **disputed-only**: All its cases are disputed, so we make no claim.
- **stub**: The engine knows the name but does not calculate it. It answers `#N/IMPL!`.
- **volatile**: It changes on every calculation. We check the range and the shape, and those cases pass.
- **untested**: No cases yet.
- **not-available**: It needs the network or a desktop application. The engine keeps the formula and always answers with an error that says why.

## Functions

Groups follow the engine's source. "Other spreadsheets" holds functions that other
spreadsheet programs have under these names. "Cases" is verified cases that pass, of all verified cases.

### Compatibility

37 functions; 155 of 155 verified cases pass.

| Function | State | Cases | Disputed |
|---|---|---:|---:|
| BETADIST | pass | 4 of 4 |  |
| BETAINV | pass | 4 of 4 |  |
| BINOMDIST | pass | 4 of 4 |  |
| CHIDIST | pass | 4 of 4 |  |
| CHIINV | pass | 4 of 4 |  |
| CHITEST | pass | 3 of 3 |  |
| CONFIDENCE | pass | 5 of 5 |  |
| COVAR | pass | 3 of 3 |  |
| CRITBINOM | pass | 4 of 4 |  |
| EXPONDIST | pass | 4 of 4 |  |
| FDIST | pass | 4 of 4 |  |
| FINV | pass | 4 of 4 |  |
| FTEST | pass | 3 of 3 |  |
| GAMMADIST | pass | 4 of 4 |  |
| GAMMAINV | pass | 4 of 4 |  |
| HYPGEOMDIST | pass | 4 of 4 |  |
| LOGINV | pass | 4 of 4 |  |
| LOGNORMDIST | pass | 4 of 4 |  |
| MODE | pass | 4 of 4 |  |
| NEGBINOMDIST | pass | 4 of 4 |  |
| NORMDIST | pass | 3 of 3 |  |
| NORMINV | pass | 3 of 3 |  |
| NORMSDIST | pass | 4 of 4 |  |
| NORMSINV | pass | 3 of 3 |  |
| PERCENTILE | pass | 4 of 4 |  |
| PERCENTRANK | pass | 6 of 6 |  |
| POISSON | pass | 5 of 5 |  |
| QUARTILE | pass | 4 of 4 |  |
| RANK | pass | 5 of 5 |  |
| STDEVP | pass | 6 of 6 |  |
| TDIST | pass | 5 of 5 |  |
| TINV | pass | 4 of 4 |  |
| TTEST | pass | 5 of 5 |  |
| VAR | pass | 5 of 5 |  |
| VARP | pass | 6 of 6 |  |
| WEIBULL | pass | 5 of 5 |  |
| ZTEST | pass | 4 of 4 |  |

### Database

17 functions; 66 of 66 verified cases pass.

| Function | State | Cases | Disputed |
|---|---|---:|---:|
| CORREL | pass | 6 of 6 |  |
| DAVERAGE | pass | 4 of 4 |  |
| DCOUNT | pass | 3 of 3 |  |
| DCOUNTA | pass | 4 of 4 |  |
| DGET | pass | 3 of 3 |  |
| DMAX | pass | 3 of 3 |  |
| DMIN | pass | 3 of 3 |  |
| DPRODUCT | pass | 3 of 3 |  |
| DSTDEV | pass | 3 of 3 |  |
| DSTDEVP | pass | 3 of 3 |  |
| DSUM | pass | 5 of 5 |  |
| DVAR | pass | 3 of 3 |  |
| DVARP | pass | 3 of 3 |  |
| INTERCEPT | pass | 5 of 5 |  |
| RSQ | pass | 5 of 5 |  |
| SLOPE | pass | 5 of 5 |  |
| STEYX | pass | 5 of 5 |  |

### Date and time

25 functions; 123 of 123 verified cases pass.

| Function | State | Cases | Disputed |
|---|---|---:|---:|
| DATE | pass | 6 of 6 |  |
| DATEDIF | pass | 6 of 6 |  |
| DATEVALUE | pass | 4 of 4 |  |
| DAY | pass | 4 of 4 |  |
| DAYS | pass | 4 of 4 |  |
| DAYS360 | pass | 4 of 4 |  |
| EDATE | pass | 5 of 5 |  |
| EOMONTH | pass | 4 of 4 |  |
| HOUR | pass | 4 of 4 |  |
| ISOWEEKNUM | pass | 4 of 4 |  |
| MINUTE | pass | 4 of 4 |  |
| MONTH | pass | 4 of 4 |  |
| NETWORKDAYS | pass | 5 of 5 |  |
| NETWORKDAYS.INTL | pass | 8 of 8 |  |
| NOW | volatile | 3 of 3 |  |
| SECOND | pass | 4 of 4 |  |
| TIME | pass | 6 of 6 |  |
| TIMEVALUE | pass | 4 of 4 |  |
| TODAY | volatile | 3 of 3 |  |
| WEEKDAY | pass | 7 of 7 |  |
| WEEKNUM | pass | 7 of 7 |  |
| WORKDAY | pass | 5 of 5 |  |
| WORKDAY.INTL | pass | 8 of 8 |  |
| YEAR | pass | 4 of 4 |  |
| YEARFRAC | pass | 6 of 6 |  |

### Dynamic array

2 functions; 11 of 11 verified cases pass.

| Function | State | Cases | Disputed |
|---|---|---:|---:|
| RANDARRAY | volatile | 4 of 4 | 2 |
| SEQUENCE | pass | 7 of 7 |  |

### Engineering

56 functions; 258 of 258 verified cases pass.

| Function | State | Cases | Disputed |
|---|---|---:|---:|
| BESSELI | pass | 5 of 5 |  |
| BESSELJ | pass | 5 of 5 |  |
| BESSELK | pass | 5 of 5 |  |
| BESSELY | pass | 5 of 5 |  |
| BIN2DEC | pass | 5 of 5 |  |
| BIN2HEX | pass | 5 of 5 |  |
| BIN2OCT | pass | 5 of 5 |  |
| BITAND | pass | 5 of 5 |  |
| BITLSHIFT | pass | 4 of 4 |  |
| BITOR | pass | 5 of 5 |  |
| BITRSHIFT | pass | 4 of 4 |  |
| BITXOR | pass | 5 of 5 |  |
| COMPLEX | pass | 6 of 6 |  |
| CONVERT | pass | 8 of 8 |  |
| DEC2BIN | pass | 6 of 6 |  |
| DEC2HEX | pass | 5 of 5 |  |
| DEC2OCT | pass | 5 of 5 |  |
| DELTA | pass | 5 of 5 |  |
| ERF | pass | 5 of 5 |  |
| ERF.PRECISE | pass | 5 of 5 |  |
| ERFC | pass | 4 of 4 |  |
| ERFC.PRECISE | pass | 4 of 4 |  |
| EUROCONVERT | pass | 6 of 6 |  |
| GESTEP | pass | 5 of 5 |  |
| HEX2BIN | pass | 6 of 6 |  |
| HEX2DEC | pass | 4 of 4 |  |
| HEX2OCT | pass | 4 of 4 |  |
| IMABS | pass | 3 of 3 |  |
| IMAGINARY | pass | 3 of 3 |  |
| IMARGUMENT | pass | 3 of 3 |  |
| IMCONJUGATE | pass | 3 of 3 |  |
| IMCOS | pass | 4 of 4 |  |
| IMCOSH | pass | 4 of 4 |  |
| IMCOT | pass | 4 of 4 |  |
| IMCSC | pass | 4 of 4 |  |
| IMCSCH | pass | 4 of 4 |  |
| IMDIV | pass | 3 of 3 |  |
| IMEXP | pass | 4 of 4 |  |
| IMLN | pass | 5 of 5 |  |
| IMLOG10 | pass | 5 of 5 |  |
| IMLOG2 | pass | 5 of 5 |  |
| IMPOWER | pass | 5 of 5 |  |
| IMPRODUCT | pass | 3 of 3 |  |
| IMREAL | pass | 3 of 3 |  |
| IMSEC | pass | 4 of 4 |  |
| IMSECH | pass | 4 of 4 |  |
| IMSIN | pass | 4 of 4 |  |
| IMSINH | pass | 4 of 4 |  |
| IMSQRT | pass | 4 of 4 |  |
| IMSUB | pass | 3 of 3 |  |
| IMSUM | pass | 4 of 4 |  |
| IMTAN | pass | 4 of 4 |  |
| OCT2BIN | pass | 4 of 4 |  |
| OCT2DEC | pass | 3 of 3 |  |
| OCT2HEX | pass | 4 of 4 |  |
| SUBTOTAL | pass | 15 of 15 |  |

### Financial

55 functions; 243 of 243 verified cases pass.

| Function | State | Cases | Disputed |
|---|---|---:|---:|
| ACCRINT | pass | 6 of 6 |  |
| ACCRINTM | pass | 4 of 4 |  |
| AMORDEGRC | pass | 3 of 3 | 1 |
| AMORLINC | pass | 4 of 4 |  |
| COUPDAYBS | pass | 6 of 6 |  |
| COUPDAYS | pass | 6 of 6 |  |
| COUPDAYSNC | pass | 6 of 6 |  |
| COUPNCD | pass | 5 of 5 |  |
| COUPNUM | pass | 5 of 5 |  |
| COUPPCD | pass | 6 of 6 |  |
| CUMIPMT | pass | 6 of 6 |  |
| CUMPRINC | pass | 4 of 4 |  |
| DB | pass | 6 of 6 |  |
| DDB | pass | 6 of 6 |  |
| DISC | pass | 5 of 5 |  |
| DOLLARDE | pass | 5 of 5 |  |
| DOLLARFR | pass | 4 of 4 |  |
| DURATION | pass | 5 of 5 |  |
| EFFECT | pass | 4 of 4 |  |
| FV | pass | 5 of 5 |  |
| FVSCHEDULE | pass | 3 of 3 |  |
| INTRATE | pass | 4 of 4 |  |
| IPMT | pass | 5 of 5 |  |
| IRR | pass | 5 of 5 |  |
| ISPMT | pass | 4 of 4 |  |
| MDURATION | pass | 5 of 5 |  |
| MIRR | pass | 4 of 4 |  |
| NOMINAL | pass | 3 of 3 |  |
| NPER | pass | 5 of 5 |  |
| NPV | pass | 5 of 5 |  |
| ODDFPRICE | pass | 3 of 3 |  |
| ODDFYIELD | pass | 4 of 4 |  |
| ODDLPRICE | pass | 4 of 4 |  |
| ODDLYIELD | pass | 4 of 4 |  |
| PDURATION | pass | 3 of 3 |  |
| PMT | pass | 4 of 4 | 1 |
| PPMT | pass | 4 of 4 |  |
| PRICE | pass | 5 of 5 | 1 |
| PRICEDISC | pass | 4 of 4 |  |
| PRICEMAT | pass | 5 of 5 |  |
| PV | pass | 4 of 4 |  |
| RATE | pass | 5 of 5 |  |
| RECEIVED | pass | 4 of 4 |  |
| RRI | pass | 3 of 3 |  |
| SLN | pass | 3 of 3 |  |
| SYD | pass | 4 of 4 |  |
| TBILLEQ | pass | 4 of 4 |  |
| TBILLPRICE | pass | 4 of 4 |  |
| TBILLYIELD | pass | 4 of 4 |  |
| VDB | pass | 6 of 6 |  |
| XIRR | pass | 3 of 3 |  |
| XNPV | pass | 3 of 3 |  |
| YIELD | pass | 4 of 4 | 1 |
| YIELDDISC | pass | 4 of 4 |  |
| YIELDMAT | pass | 4 of 4 |  |

### Information

22 functions; 76 of 76 verified cases pass.

| Function | State | Cases | Disputed |
|---|---|---:|---:|
| CELL | pass | 8 of 8 |  |
| ERROR.TYPE | pass | 6 of 6 |  |
| FORMULATEXT | pass | 3 of 3 |  |
| INFO | disputed-only | 0 of 0 | 3 |
| ISBLANK | pass | 3 of 3 |  |
| ISERR | pass | 3 of 3 |  |
| ISERROR | pass | 3 of 3 |  |
| ISEVEN | pass | 4 of 4 |  |
| ISFORMULA | pass | 3 of 3 |  |
| ISLOGICAL | pass | 3 of 3 |  |
| ISNA | pass | 3 of 3 |  |
| ISNONTEXT | pass | 3 of 3 |  |
| ISNUMBER | pass | 4 of 4 |  |
| ISODD | pass | 4 of 4 |  |
| ISOMITTED | pass | 3 of 3 |  |
| ISREF | pass | 4 of 4 |  |
| ISTEXT | pass | 3 of 3 |  |
| N | pass | 6 of 6 |  |
| NA | pass | 3 of 3 |  |
| SHEET | disputed-only | 0 of 0 | 3 |
| SHEETS | pass | 2 of 2 | 1 |
| TYPE | pass | 5 of 5 |  |

### Logical

19 functions; 82 of 82 verified cases pass.

| Function | State | Cases | Disputed |
|---|---|---:|---:|
| AND | pass | 6 of 6 |  |
| BYCOL | pass | 4 of 4 |  |
| BYROW | pass | 4 of 4 |  |
| FALSE | pass | 3 of 3 |  |
| IF | pass | 6 of 6 |  |
| IFERROR | pass | 5 of 5 |  |
| IFNA | pass | 3 of 3 |  |
| IFS | pass | 4 of 4 |  |
| LAMBDA | pass | 5 of 5 |  |
| LET | pass | 4 of 4 |  |
| MAKEARRAY | pass | 4 of 4 |  |
| MAP | pass | 4 of 4 |  |
| NOT | pass | 4 of 4 |  |
| OR | pass | 5 of 5 |  |
| REDUCE | pass | 5 of 5 |  |
| SCAN | pass | 4 of 4 |  |
| SWITCH | pass | 4 of 4 |  |
| TRUE | pass | 3 of 3 |  |
| XOR | pass | 5 of 5 |  |

### Lookup and reference

38 functions; 195 of 195 verified cases pass.

| Function | State | Cases | Disputed |
|---|---|---:|---:|
| ADDRESS | pass | 13 of 13 |  |
| AREAS | known-gap | 2 of 2 |  |
| CHOOSECOLS | pass | 5 of 5 |  |
| CHOOSEROWS | pass | 4 of 4 |  |
| DROP | pass | 5 of 5 |  |
| EXPAND | pass | 5 of 5 |  |
| FILTER | pass | 6 of 6 |  |
| FLATTEN | pass | 3 of 3 |  |
| GROUPBY | pass | 6 of 6 |  |
| HAS | pass | 5 of 5 |  |
| HASALL | pass | 4 of 4 |  |
| HASANY | pass | 3 of 3 |  |
| HLOOKUP | pass | 6 of 6 |  |
| HSTACK | pass | 3 of 3 |  |
| HYPERLINK | pass | 4 of 4 |  |
| INDEX | pass | 6 of 6 |  |
| INDIRECT | pass | 6 of 6 |  |
| LOOKUP | pass | 6 of 6 |  |
| MATCH | pass | 5 of 5 | 1 |
| MMULT | pass | 5 of 5 |  |
| OFFSET | pass | 5 of 5 |  |
| PIVOTBY | pass | 5 of 5 | 1 |
| ROW | pass | 3 of 3 |  |
| ROWS | pass | 3 of 3 |  |
| SORT | pass | 6 of 6 |  |
| SORTBY | pass | 3 of 3 | 2 |
| TAKE | pass | 6 of 6 |  |
| TOCOL | pass | 6 of 6 |  |
| TOROW | pass | 5 of 5 |  |
| TRANSPOSE | pass | 3 of 3 |  |
| TRIMRANGE | pass | 5 of 5 |  |
| UNIQUE | pass | 6 of 6 |  |
| VLOOKUP | pass | 6 of 6 |  |
| VSTACK | pass | 3 of 3 |  |
| WRAPCOLS | pass | 5 of 5 |  |
| WRAPROWS | pass | 5 of 5 |  |
| XLOOKUP | pass | 11 of 11 |  |
| XMATCH | pass | 7 of 7 |  |

### Mathematical and trigonometry

83 functions; 380 of 380 verified cases pass.

| Function | State | Cases | Disputed |
|---|---|---:|---:|
| ABS | pass | 4 of 4 |  |
| ACOS | pass | 4 of 4 |  |
| ACOSH | pass | 3 of 3 |  |
| ACOT | pass | 4 of 4 |  |
| ACOTH | pass | 3 of 3 |  |
| AGGREGATE | pass | 6 of 6 |  |
| ARABIC | pass | 5 of 5 |  |
| ASIN | pass | 4 of 4 |  |
| ASINH | pass | 3 of 3 |  |
| ATAN | pass | 4 of 4 |  |
| ATAN2 | pass | 5 of 5 |  |
| ATANH | pass | 3 of 3 |  |
| BASE | pass | 6 of 6 |  |
| CEILING | pass | 6 of 6 |  |
| CEILING.MATH | pass | 5 of 5 |  |
| CEILING.PRECISE | pass | 5 of 5 |  |
| CHOOSE | pass | 6 of 6 |  |
| COLUMN | pass | 5 of 5 | 1 |
| COLUMNS | pass | 6 of 6 |  |
| COMBIN | pass | 5 of 5 |  |
| COMBINA | pass | 5 of 5 |  |
| COS | pass | 4 of 4 |  |
| COSH | pass | 3 of 3 |  |
| COT | pass | 5 of 5 |  |
| COTH | pass | 4 of 4 |  |
| CSC | pass | 4 of 4 |  |
| CSCH | pass | 4 of 4 |  |
| DECIMAL | pass | 4 of 4 |  |
| DEGREES | pass | 3 of 3 |  |
| EVEN | pass | 5 of 5 |  |
| EXP | pass | 4 of 4 |  |
| FACT | pass | 6 of 6 |  |
| FACTDOUBLE | pass | 5 of 5 |  |
| FLOOR | pass | 6 of 6 |  |
| FLOOR.MATH | pass | 5 of 5 |  |
| FLOOR.PRECISE | pass | 5 of 5 |  |
| GCD | pass | 6 of 6 |  |
| INT | pass | 4 of 4 |  |
| ISO.CEILING | pass | 5 of 5 |  |
| LCM | pass | 5 of 5 |  |
| LN | pass | 4 of 4 |  |
| LOG | pass | 5 of 5 |  |
| LOG10 | pass | 4 of 4 |  |
| MAX | pass | 5 of 5 |  |
| MDETERM | pass | 5 of 5 |  |
| MIN | pass | 5 of 5 |  |
| MINVERSE | pass | 5 of 5 |  |
| MOD | pass | 6 of 6 |  |
| MROUND | pass | 5 of 5 |  |
| MULTINOMIAL | pass | 4 of 4 |  |
| MUNIT | pass | 4 of 4 |  |
| ODD | pass | 6 of 6 |  |
| PERCENTOF | pass | 4 of 4 |  |
| PI | pass | 3 of 3 |  |
| POWER | pass | 5 of 5 | 1 |
| PRODUCT | pass | 4 of 4 |  |
| QUOTIENT | pass | 5 of 5 |  |
| RADIANS | pass | 4 of 4 |  |
| RAND | volatile | 3 of 3 |  |
| RANDBETWEEN | volatile | 4 of 4 |  |
| ROMAN | pass | 6 of 6 |  |
| ROUND | pass | 6 of 6 |  |
| ROUNDDOWN | pass | 6 of 6 |  |
| ROUNDUP | pass | 6 of 6 |  |
| SEC | pass | 4 of 4 |  |
| SECH | pass | 4 of 4 |  |
| SERIESSUM | pass | 4 of 4 |  |
| SIGN | pass | 4 of 4 |  |
| SIN | pass | 4 of 4 |  |
| SINH | pass | 3 of 3 |  |
| SQRT | pass | 4 of 4 |  |
| SQRTPI | pass | 3 of 3 |  |
| SUM | pass | 6 of 6 |  |
| SUMIF | pass | 6 of 6 |  |
| SUMIFS | pass | 5 of 5 |  |
| SUMPRODUCT | pass | 6 of 6 |  |
| SUMSQ | pass | 4 of 4 |  |
| SUMX2MY2 | pass | 4 of 4 |  |
| SUMX2PY2 | pass | 4 of 4 |  |
| SUMXMY2 | pass | 4 of 4 |  |
| TAN | pass | 4 of 4 |  |
| TANH | pass | 3 of 3 |  |
| TRUNC | pass | 6 of 6 |  |

### Not available

28 functions; 0 of 0 verified cases pass.

| Function | State | Cases | Disputed |
|---|---|---:|---:|
| CALL | not-available | 0 of 0 |  |
| CUBEKPIMEMBER | not-available | 0 of 0 |  |
| CUBEMEMBER | not-available | 0 of 0 |  |
| CUBEMEMBERPROPERTY | not-available | 0 of 0 |  |
| CUBERANKEDMEMBER | not-available | 0 of 0 |  |
| CUBESET | not-available | 0 of 0 |  |
| CUBESETCOUNT | not-available | 0 of 0 |  |
| CUBEVALUE | not-available | 0 of 0 |  |
| DETECTLANGUAGE | not-available | 0 of 0 |  |
| ENTITY | not-available | 0 of 0 |  |
| FIELDVALUE | not-available | 0 of 0 |  |
| GETPIVOTDATA | not-available | 0 of 0 |  |
| GOOGLEFINANCE | not-available | 0 of 0 |  |
| GOOGLETRANSLATE | not-available | 0 of 0 |  |
| IMAGE | not-available | 0 of 0 |  |
| IMPORTCSV | not-available | 0 of 0 |  |
| IMPORTDATA | not-available | 0 of 0 |  |
| IMPORTFEED | not-available | 0 of 0 |  |
| IMPORTHTML | not-available | 0 of 0 |  |
| IMPORTRANGE | not-available | 0 of 0 |  |
| IMPORTTEXT | not-available | 0 of 0 |  |
| IMPORTXML | not-available | 0 of 0 |  |
| REGISTER.ID | not-available | 0 of 0 |  |
| RTD | not-available | 0 of 0 |  |
| SPARKLINE | not-available | 0 of 0 |  |
| STOCKHISTORY | not-available | 0 of 0 |  |
| TRANSLATE | not-available | 0 of 0 |  |
| WEBSERVICE | not-available | 0 of 0 |  |

### Operators as functions

14 functions; 41 of 41 verified cases pass.

| Function | State | Cases | Disputed |
|---|---|---:|---:|
| ADD | pass | 3 of 3 |  |
| DIVIDE | pass | 3 of 3 |  |
| EQ | pass | 3 of 3 |  |
| GT | pass | 3 of 3 |  |
| GTE | pass | 3 of 3 |  |
| LT | pass | 3 of 3 |  |
| LTE | pass | 3 of 3 |  |
| MINUS | pass | 3 of 3 |  |
| MULTIPLY | pass | 3 of 3 |  |
| NE | pass | 3 of 3 |  |
| POW | pass | 2 of 2 | 1 |
| UMINUS | pass | 3 of 3 |  |
| UNARY_PERCENT | pass | 3 of 3 |  |
| UPLUS | pass | 3 of 3 |  |

### Other spreadsheets

21 functions; 71 of 71 verified cases pass.

| Function | State | Cases | Disputed |
|---|---|---:|---:|
| ARRAYFORMULA | pass | 3 of 3 |  |
| ARRAY_CONSTRAIN | pass | 3 of 3 |  |
| AVERAGE.WEIGHTED | pass | 4 of 4 |  |
| COUNTUNIQUE | pass | 3 of 3 |  |
| COUNTUNIQUEIFS | pass | 3 of 3 | 1 |
| EPOCHTODATE | pass | 4 of 4 |  |
| ISBETWEEN | pass | 4 of 4 |  |
| ISDATE | pass | 3 of 3 |  |
| ISEMAIL | pass | 3 of 3 |  |
| ISURL | pass | 3 of 3 |  |
| JOIN | pass | 3 of 3 |  |
| MARGINOFERROR | pass | 3 of 3 |  |
| QUERY | pass | 4 of 4 | 2 |
| REGEXMATCH | pass | 3 of 3 | 1 |
| SORTN | pass | 5 of 5 |  |
| SPLIT | pass | 5 of 5 | 1 |
| TO_DATE | pass | 3 of 3 |  |
| TO_DOLLARS | pass | 3 of 3 |  |
| TO_PERCENT | pass | 3 of 3 |  |
| TO_PURE_NUMBER | pass | 3 of 3 |  |
| TO_TEXT | pass | 3 of 3 |  |

### Statistical

105 functions; 482 of 482 verified cases pass.

| Function | State | Cases | Disputed |
|---|---|---:|---:|
| AVEDEV | pass | 4 of 4 |  |
| AVERAGE | pass | 5 of 5 |  |
| AVERAGEA | pass | 5 of 5 |  |
| AVERAGEIF | pass | 6 of 6 |  |
| AVERAGEIFS | pass | 4 of 4 |  |
| BETA.DIST | pass | 6 of 6 |  |
| BETA.INV | pass | 4 of 4 |  |
| BINOM.DIST | pass | 5 of 5 |  |
| BINOM.DIST.RANGE | pass | 5 of 5 |  |
| BINOM.INV | pass | 4 of 4 |  |
| CHISQ.DIST | pass | 5 of 5 |  |
| CHISQ.DIST.RT | pass | 4 of 4 |  |
| CHISQ.INV | pass | 4 of 4 |  |
| CHISQ.INV.RT | pass | 4 of 4 |  |
| CHISQ.TEST | pass | 4 of 4 |  |
| CONFIDENCE.NORM | pass | 4 of 4 |  |
| CONFIDENCE.T | pass | 4 of 4 |  |
| COUNT | pass | 5 of 5 |  |
| COUNTA | pass | 4 of 4 |  |
| COUNTBLANK | pass | 4 of 4 |  |
| COUNTIF | pass | 6 of 6 |  |
| COUNTIFS | pass | 6 of 6 |  |
| COVARIANCE.P | pass | 3 of 3 |  |
| COVARIANCE.S | pass | 4 of 4 |  |
| DEVSQ | pass | 4 of 4 |  |
| EXPON.DIST | pass | 5 of 5 |  |
| F.DIST | pass | 5 of 5 |  |
| F.DIST.RT | pass | 4 of 4 |  |
| F.INV | pass | 4 of 4 |  |
| F.INV.RT | pass | 4 of 4 |  |
| F.TEST | pass | 4 of 4 |  |
| FISHER | pass | 4 of 4 |  |
| FISHERINV | pass | 4 of 4 |  |
| FORECAST | pass | 5 of 5 |  |
| FORECAST.ETS | pass | 6 of 6 |  |
| FORECAST.ETS.CONFINT | pass | 4 of 4 |  |
| FORECAST.ETS.SEASONALITY | pass | 4 of 4 |  |
| FORECAST.ETS.STAT | pass | 4 of 4 |  |
| FORECAST.LINEAR | pass | 5 of 5 |  |
| FREQUENCY | pass | 4 of 4 |  |
| GAMMA | pass | 5 of 5 |  |
| GAMMA.DIST | pass | 5 of 5 |  |
| GAMMA.INV | pass | 4 of 4 |  |
| GAMMALN | pass | 4 of 4 |  |
| GAMMALN.PRECISE | pass | 4 of 4 |  |
| GAUSS | pass | 4 of 4 |  |
| GEOMEAN | pass | 4 of 4 |  |
| GROWTH | pass | 3 of 3 | 2 |
| HARMEAN | pass | 4 of 4 |  |
| HYPGEOM.DIST | pass | 5 of 5 |  |
| KURT | pass | 4 of 4 |  |
| LARGE | pass | 5 of 5 |  |
| LINEST | pass | 5 of 5 | 1 |
| LOGEST | pass | 5 of 5 |  |
| LOGNORM.DIST | pass | 5 of 5 |  |
| LOGNORM.INV | pass | 5 of 5 |  |
| MAXA | pass | 5 of 5 |  |
| MAXIFS | pass | 5 of 5 |  |
| MEDIAN | pass | 5 of 5 |  |
| MINA | pass | 4 of 4 |  |
| MINIFS | pass | 5 of 5 |  |
| MODE.MULT | pass | 3 of 3 | 1 |
| MODE.SNGL | pass | 4 of 4 |  |
| NEGBINOM.DIST | pass | 5 of 5 |  |
| NORM.DIST | pass | 5 of 5 |  |
| NORM.INV | pass | 4 of 4 |  |
| NORM.S.DIST | pass | 4 of 4 |  |
| NORM.S.INV | pass | 4 of 4 |  |
| PEARSON | pass | 4 of 4 |  |
| PERCENTILE.EXC | pass | 4 of 4 |  |
| PERCENTILE.INC | pass | 4 of 4 |  |
| PERCENTRANK.EXC | pass | 5 of 5 |  |
| PERCENTRANK.INC | pass | 6 of 6 |  |
| PERMUT | pass | 5 of 5 |  |
| PERMUTATIONA | pass | 5 of 5 |  |
| PHI | pass | 4 of 4 |  |
| POISSON.DIST | pass | 5 of 5 |  |
| PROB | pass | 5 of 5 | 1 |
| QUARTILE.EXC | pass | 5 of 5 |  |
| QUARTILE.INC | pass | 4 of 4 |  |
| RANK.AVG | pass | 5 of 5 |  |
| RANK.EQ | pass | 5 of 5 |  |
| SKEW | pass | 4 of 4 |  |
| SKEW.P | pass | 4 of 4 |  |
| SMALL | pass | 5 of 5 |  |
| STANDARDIZE | pass | 4 of 4 |  |
| STDEV | pass | 5 of 5 |  |
| STDEV.P | pass | 6 of 6 |  |
| STDEV.S | pass | 5 of 5 |  |
| STDEVA | pass | 5 of 5 |  |
| STDEVPA | pass | 6 of 6 |  |
| T.DIST | pass | 5 of 5 |  |
| T.DIST.2T | pass | 4 of 4 |  |
| T.DIST.RT | pass | 4 of 4 |  |
| T.INV | pass | 5 of 5 |  |
| T.INV.2T | pass | 5 of 5 |  |
| T.TEST | pass | 5 of 5 |  |
| TREND | pass | 5 of 5 |  |
| TRIMMEAN | pass | 5 of 5 |  |
| VAR.P | pass | 6 of 6 |  |
| VAR.S | pass | 5 of 5 |  |
| VARA | pass | 5 of 5 |  |
| VARPA | pass | 6 of 6 |  |
| WEIBULL.DIST | pass | 5 of 5 |  |
| Z.TEST | pass | 4 of 4 |  |

### Text

51 functions; 207 of 207 verified cases pass.

| Function | State | Cases | Disputed |
|---|---|---:|---:|
| ARRAYTOTEXT | pass | 4 of 4 |  |
| ASC | pass | 3 of 3 |  |
| BAHTTEXT | pass | 6 of 6 |  |
| CHAR | pass | 4 of 4 |  |
| CLEAN | pass | 3 of 3 |  |
| CODE | pass | 3 of 3 |  |
| CONCAT | pass | 4 of 4 |  |
| CONCATENATE | pass | 4 of 4 |  |
| DBCS | pass | 4 of 4 |  |
| DOLLAR | pass | 5 of 5 |  |
| ECMA.CEILING | untested | 0 of 0 |  |
| ENCODEURL | disputed-only | 0 of 0 | 3 |
| EXACT | pass | 4 of 4 |  |
| FIND | pass | 6 of 6 |  |
| FINDB | pass | 3 of 3 |  |
| FIXED | pass | 5 of 5 |  |
| FORMATNUMBER | pass | 5 of 5 |  |
| JIS | pass | 4 of 4 |  |
| LEFT | pass | 5 of 5 |  |
| LEFTB | pass | 3 of 3 |  |
| LEN | pass | 4 of 4 |  |
| LENB | pass | 3 of 3 |  |
| LOWER | pass | 3 of 3 |  |
| MID | pass | 5 of 5 |  |
| MIDB | pass | 3 of 3 |  |
| NUMBERVALUE | pass | 6 of 6 |  |
| PHONETIC | pass | 1 of 1 | 2 |
| PROPER | pass | 3 of 3 |  |
| REGEXEXTRACT | pass | 4 of 4 |  |
| REGEXREPLACE | pass | 5 of 5 |  |
| REGEXTEST | pass | 4 of 4 |  |
| REPLACE | pass | 5 of 5 |  |
| REPLACEB | pass | 3 of 3 |  |
| REPT | pass | 6 of 6 |  |
| RIGHT | pass | 5 of 5 |  |
| RIGHTB | pass | 3 of 3 |  |
| SEARCH | pass | 6 of 6 |  |
| SEARCHB | pass | 3 of 3 |  |
| SUBSTITUTE | pass | 6 of 6 |  |
| T | pass | 4 of 4 |  |
| TEXT | pass | 6 of 6 |  |
| TEXTAFTER | pass | 6 of 6 |  |
| TEXTBEFORE | pass | 5 of 5 |  |
| TEXTJOIN | pass | 4 of 4 |  |
| TEXTSPLIT | pass | 6 of 6 |  |
| TRIM | pass | 3 of 3 |  |
| UNICHAR | pass | 4 of 4 |  |
| UNICODE | pass | 4 of 4 |  |
| UPPER | pass | 3 of 3 |  |
| VALUE | pass | 4 of 4 |  |
| VALUETOTEXT | pass | 5 of 5 |  |

### Web

1 functions; 5 of 5 verified cases pass.

| Function | State | Cases | Disputed |
|---|---|---:|---:|
| FILTERXML | pass | 5 of 5 | 1 |

## Failing cases

None.

## Known gaps

The expected value is right and the engine gives another one. We know why.

| Case | Formula | Expected | Got | Why |
|---|---|---|---|---|
| areas-03 | `=AREAS(B2:D4 B2)` | `1` | `#ERROR!` | The formula reader has no operator for the intersection of two references (a space). |

## Disputed cases

A second reviewer disagreed with these cases, could not judge them, or found them ambiguous,
or the reference does not state the result.
We run them and show the result. They never count for or against a function.

| Case | Formula | Expected | Got | Agrees | Why it is disputed |
|---|---|---|---|---|---|
| amordegrc-04 | `=AMORDEGRC(2400,DATE(2008,8,19),DATE(2008,12,31),300,1,0.22,1)` | `#NUM!` | `#NUM!` | yes | Second reviewer cannot judge: sources conflict on asset lives between four and five years. |
| column-01 | `=COLUMN()` | `26` | `26` | yes | Second reviewer cannot judge: the result depends on which cell holds the formula (here Z100). |
| countuniqueifs-04 | `=COUNTUNIQUEIFS(A1:A5,B1:B4,">20")` | `#VALUE!` | `#VALUE!` | yes | Second reviewer none; the reference does not state this result, so the collector could not confirm it. Collector's note: error value not stated on the page |
| encodeurl-01 | `=ENCODEURL("http://contoso.sharepoint.com/Finance/Profit and Loss Statement.xlsx")` | `"http%3A%2F%2Fcontoso.sharepoint.com%2FFinance%2FProfit%20and%20Loss%20Statement.xlsx"` | `"http%3A%2F%2Fcontoso.sharepoint.com%2FFinance%2FProfit%20and%20Loss%20Statement.xlsx"` | yes | Second reviewer cannot judge: the function's availability and result depend on the platform. |
| encodeurl-02 | `=ENCODEURL("a&b=c d")` | `"a%26b%3Dc%20d"` | `"a%26b%3Dc%20d"` | yes | Second reviewer cannot judge: the function's availability and result depend on the platform. |
| encodeurl-03 | `=ENCODEURL("100% sure?")` | `"100%25%20sure%3F"` | `"100%25%20sure%3F"` | yes | Second reviewer cannot judge: the function's availability and result depend on the platform. |
| filterxml-06 | `=FILTERXML("<t><s>red</s><s>green</s><s>blue</s></t>","//z")` | `#VALUE!` | `#VALUE!` | yes | Second reviewer none; the reference does not state this result, so the collector could not confirm it. Collector's note: no node matches; widely observed, not stated on the page |
| growth-01 | `=GROWTH(B1:B6,A1:A6,C1:C2)` | `{320196.7183634715; 468536.0541840472}` | `{320196.71836348687; 468536.05418407544}` | yes | Second reviewer cannot judge: the last digits are too sensitive to rounding for a strict tolerance. |
| growth-02 | `=GROWTH(B1:B6,A1:A6)` | `{32618.20377353977; 47729.42261474775; 69841.30085621744; 102197.0733788324; 149542.4867400457; 218821.8762145949}` | `{32618.203773538728; 47729.4226147469; 69841.30085621707; 102197.07337883314; 149542.48674004886; 218821.87621460267}` | yes | Second reviewer cannot judge: the last digits are too sensitive to rounding for a strict tolerance. |
| info-01 | `=INFO("memavail")` | `#N/A` | `#N/A` | yes | Second reviewer cannot judge: the function's availability and result depend on the platform. Collector's note: no longer supported type\_text |
| info-02 | `=INFO("memused")` | `#N/A` | `#N/A` | yes | Second reviewer cannot judge: the function's availability and result depend on the platform. Collector's note: no longer supported type\_text |
| info-03 | `=INFO("totmem")` | `#N/A` | `#N/A` | yes | Second reviewer cannot judge: the function's availability and result depend on the platform. Collector's note: no longer supported type\_text |
| linest-03 | `=LINEST(E1:E11,A1:D11,TRUE,TRUE)` | `{-234.23716447120432, 2553.2106603915495, 12529.768167086737, 27.64138736602, 52317.83050729225; 13.268011475500389, 530.6691519303776, 400.066838193953, 5.429…` | `{-234.23716447119642, 2553.210660391953, 12529.768167086835, 27.64138736601234, 52317.83050730929; 13.268011475500384, 530.6691519303799, 400.06683819395266, 5…` | yes | Second reviewer cannot judge: the last digits are too sensitive to rounding for a strict tolerance. Collector's note: Multiple regression; looser tolerance for conditioning. Unused cells are #N/A. |
| match-03 | `=MATCH(40,B2:B5,-1)` | `#N/A` | `4` | no | Second reviewer agrees, but the data is not in the order this match type requires. |
| mode.mult-03 | `=MODE.MULT(A1:A5)` | `6` | `6` | yes | Second reviewer disagrees on the type only: expects a 1x1 array holding the same value. Collector's note: single mode: a 1x1 result, same as a scalar |
| phonetic-01 | `=PHONETIC(A1)` | `"東京都"` | `"東京都"` | yes | Second reviewer none; the reference does not state this result, so the collector could not confirm it. Collector's note: no furigana stored, so Excel returns the cell text (not stated on the page) |
| phonetic-02 | `=PHONETIC(A1:B2)` | `"abc"` | `"abc"` | yes | Second reviewer none; the reference does not state this result, so the collector could not confirm it. Collector's note: no furigana stored, so Excel returns the cell text (not stated on the page) |
| pivotby-06 | `=PIVOTBY(A1:A5,B1:B4,C1:C5,SUM)` | `#VALUE!` | `#VALUE!` | yes | Second reviewer none; the reference does not state this result, so the collector could not confirm it. Collector's note: error value not stated on the page |
| pmt-05 | `=PMT(5%,0,1000)` | `#NUM!` | `#NUM!` | yes | Second reviewer disagrees: expects #DIV/0! when the number of periods is zero. |
| pow-03 | `=POW(-8,1/3)` | `#NUM!` | `-2` | no | Second reviewer cannot judge: the same question as power-04, where the reviewers disagree about the real cube root. |
| power-04 | `=POWER(-8,1/3)` | `#NUM!` | `-2` | no | Second reviewer disagrees: expects a number, about -2 (the real cube root), not an error. |
| price-03 | `=PRICE(DATE(2021,2,10),DATE(2025,7,20),5%,4%,100,4,3)` | `104.0647736201984` | `104.05055073542015` | no | Triage cannot judge: the reference counts the actual days to the next coupon, while published ports of the function (ours too) take the length of the period less the accrued days. For this basis they differ. |
| prob-06 | `=PROB({1,2},{0,1},1)` | `#NUM!` | `0` | no | Second reviewer disagrees: expects the number 0, because a zero probability is accepted in practice. |
| query-05 | `=QUERY(A2:C5,"select A where B = 'eng'",0)` | `#N/A` | `#N/A` | yes | Second reviewer none; the reference does not state this result, so the collector could not confirm it. Collector's note: string comparison is case-sensitive; empty result is #N/A in Sheets (not stated on the pages) |
| query-06 | `=QUERY(A1:C5,"selec A",1)` | `#VALUE!` | `#VALUE!` | yes | Second reviewer none; the reference does not state this result, so the collector could not confirm it. Collector's note: unparsable query; error value from Sheets behaviour, not stated on the pages |
| randarray-03 | `=RANDARRAY(4,1,1,6,TRUE)` | `{1 to 6; 1 to 6; 1 to 6; 1 to 6}` | `within the range` | yes | Second reviewer agrees, but the case does not check that the results are whole numbers. Collector's note: volatile: range and shape only; whole numbers (integrality not checked) |
| randarray-05 | `=SUM(RANDARRAY(2,2,3,3,TRUE))` | `12` | `12` | yes | Second reviewer cannot judge: the reference asks for a minimum below the maximum, and here they are equal. Collector's note: min=max forces every value to 3 |
| regexmatch-04 | `=REGEXMATCH(123,"2")` | `#VALUE!` | `#VALUE!` | yes | Second reviewer none; the reference does not state this result, so the collector could not confirm it. Collector's note: page says numbers are not accepted; the error value is Sheets behaviour |
| sheet-01 | `=SHEET()` | `1` | `1` | yes | Second reviewer agrees, but the result depends on the workbook having exactly one sheet. Collector's note: assumes the case runs in a workbook with exactly one sheet |
| sheet-02 | `=SHEET(A1)` | `1` | `1` | yes | Second reviewer agrees, but the result depends on the workbook having exactly one sheet. Collector's note: assumes the case runs in a workbook with exactly one sheet |
| sheet-03 | `=SHEET("no_such_sheet_xyz")` | `#N/A` | `#N/A` | yes | Second reviewer agrees, provided that no sheet has the name used in the formula. Collector's note: page writes it as #NA |
| sheets-01 | `=SHEETS()` | `1` | `1` | yes | Second reviewer agrees, but the result depends on the workbook having exactly one sheet. Collector's note: assumes the case runs in a workbook with exactly one sheet |
| sortby-01 | `=SORTBY(A1:A4,B1:B4)` | `{"Ann"; "Cat"; "Tom"; "Bob"}` | `{"Ann"; "Cat"; "Tom"; "Bob"}` | yes | Second reviewer agrees, but the reference does not promise that ties keep their input order. Collector's note: ties keep original order |
| sortby-02 | `=SORTBY(A1:A4,B1:B4,-1)` | `{"Bob"; "Tom"; "Ann"; "Cat"}` | `{"Bob"; "Tom"; "Ann"; "Cat"}` | yes | Second reviewer agrees, but the reference does not promise that ties keep their input order. |
| split-06 | `=SPLIT("abc","")` | `#VALUE!` | `#VALUE!` | yes | Second reviewer none; the reference does not state this result, so the collector could not confirm it. Collector's note: empty delimiter; not stated on the page |
| yield-03 | `=YIELD(DATE(2021,2,10),DATE(2025,7,20),5%,95,100,4,3)` | `0.0630409292243794` | `0.06298633342577224` | no | Triage cannot judge: the reference counts the actual days to the next coupon, while published ports of the function (ours too) take the length of the period less the accrued days. For this basis they differ. Collector's note: Iterative result. |

## Run it again

From the repository root:

```sh
cargo test -p alephgrid-core scoreboard -- --nocapture
python3 tools/scoreboard/render.py
```

The first command writes `target/scoreboard.json`. It does not fail when a case fails.
The second command writes this page and the website's data.

To change a case, edit it at its source and merge again with `tools/scoreboard/merge_cases.py`.
Every case needs a source. Never copy an expected value from the engine.
