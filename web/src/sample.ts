// The one sample workbook: every page that offers it uses these words and makes the same thing.
import { formatCount } from "./format";

export const SAMPLE_NAME = "US flights";
export const SAMPLE_ROWS = 10_000_000;
export const SAMPLE_LABEL = `Sample: ${SAMPLE_NAME}`;
export const SAMPLE_ABOUT = `${formatCount(SAMPLE_ROWS)} rows to try`;
