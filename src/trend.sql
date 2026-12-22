-- Two adjacent rolling windows. Bucket zero starts at the previous window.
WITH bounds AS (
 SELECT now() AS stop_at, now()-2*$1::int*interval '1 hour' AS start_at,
        $1::int*3600/$2::int AS step
), samples AS (
 SELECT floor(extract(epoch FROM started-start_at)/step)::int AS bucket,
        count(*) AS calls, count(*) FILTER (WHERE status=200) AS ok,
        count(*) FILTER (WHERE status<>0) AS finished,
        count(*) FILTER (WHERE status=200 AND tokens IS NULL) AS missing,
        count(*) FILTER (WHERE status=200 AND meter->>'estimated'='true') AS estimated,
        sum(tokens) AS tokens,
        sum((meter->>'first_text_ms')::bigint) FILTER (WHERE status=200 AND streaming) AS latency,
        count(meter->>'first_text_ms') FILTER (WHERE status=200 AND streaming) AS measured,
        sum(first_ms) FILTER (WHERE status=200 AND NOT streaming) AS plain_ms,
        count(first_ms) FILTER (WHERE status=200 AND NOT streaming) AS plain_count
 FROM metered_requests CROSS JOIN bounds
 WHERE started>=start_at AND started<stop_at
 GROUP BY 1
)
SELECT jsonb_build_object('start',floor(extract(epoch FROM start_at)*1000),
 'step',step*1000,'points',(SELECT jsonb_agg(to_jsonb(s) ORDER BY i)
 FROM generate_series(0,2*$2::int-1) i LEFT JOIN samples s ON s.bucket=i))
FROM bounds
