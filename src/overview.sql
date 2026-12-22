WITH tz AS (SELECT (now() AT TIME ZONE 'Asia/Shanghai')::date AS today),
daily AS (
 SELECT (started AT TIME ZONE 'Asia/Shanghai')::date AS day,
 count(*) FILTER (WHERE status=200 AND tokens IS NULL) AS missing,
 count(*) FILTER (WHERE status=200 AND meter->>'estimated'='true') AS estimated,
 count(*) AS calls, count(*) FILTER(WHERE status=200) AS ok,
 count(*) FILTER(WHERE status NOT IN (0,200)) AS errors,
 count(*) FILTER(WHERE status=429) AS limited,
 count(*) FILTER(WHERE streaming) AS streams,
 sum(tokens) AS tokens, sum((meter->>'input')::bigint) AS input,
 sum((meter->>'output')::bigint) AS output, sum((meter->>'cached')::bigint) AS cached,
 sum((meter->>'usd')::numeric) AS usd, sum((meter->>'credits')::numeric) AS credits,
 count(*) FILTER(WHERE status=200 AND meter->>'usd' IS NOT NULL) AS priced
 FROM metered_requests,tz WHERE started>=((today-29)::timestamp AT TIME ZONE 'Asia/Shanghai')
 GROUP BY 1
), recent AS (
 SELECT r.*,a.provider FROM metered_requests r LEFT JOIN accounts a ON a.id=r.account
 WHERE started>=now()-interval '24 hours'
), samples AS (
 -- Route identity is the published alias plus provider. A request rejected
 -- before assignment has no upstream result. Ignore client cancellations.
 SELECT r.id,r.model,r.provider,r.status,r.detail,r.started,r.elapsed_ms,
        r.started + coalesce(r.elapsed_ms,0)*interval '1 millisecond' AS finished
 FROM recent r WHERE r.provider IS NOT NULL AND (r.status IN (0,200,429) OR r.status>=500)
), latest AS (
 SELECT DISTINCT ON (model,provider) *
 FROM samples WHERE status<>0 ORDER BY model,provider,finished DESC,started DESC,id
), live_routes AS (
 SELECT t.id AS route,l.id,l.model,l.status,l.detail,l.started,l.elapsed_ms,coalesce(p.active,0) AS active
 FROM routes t LEFT JOIN latest l ON l.provider=t.provider AND l.model=t.alias
 LEFT JOIN (SELECT model,provider,count(*) AS active FROM samples WHERE status=0 GROUP BY model,provider) p
 ON p.provider=t.provider AND p.model=t.alias
 WHERE t.enabled
), totals AS (
 SELECT model,provider,grouping(model) AS channel,count(*) AS calls,
 count(*) FILTER(WHERE status=200) AS ok,count(*) FILTER(WHERE status=0) AS pending,
 count(*) FILTER(WHERE status=429) AS limited,count(*) FILTER(WHERE status>=500) AS failures,
 round(avg(first_ms)) AS first_ms,round(avg(elapsed_ms)) AS elapsed_ms,
 sum(tokens) AS tokens,sum((meter->>'usd')::numeric) AS usd,sum((meter->>'credits')::numeric) AS credits
 FROM recent GROUP BY GROUPING SETS ((model),(provider))
), history AS (
 SELECT today-n AS date,d.* FROM tz CROSS JOIN generate_series(0,29) n
 LEFT JOIN daily d ON d.day=today-n ORDER BY date DESC
), tasks AS (
 SELECT i.id,created,a.name AS account,task,automatic,outcome FROM inspections i LEFT JOIN accounts a ON i.account=a.id ORDER BY i.id DESC LIMIT 30
)
SELECT jsonb_build_object(
 'history',(SELECT jsonb_agg(h ORDER BY h.date DESC) FROM history h),
 'models',coalesce((SELECT jsonb_agg(t) FROM (SELECT * FROM totals WHERE channel=0 ORDER BY calls DESC,model LIMIT 100) t),'[]'),
 'channels',coalesce((SELECT jsonb_agg(t) FROM (SELECT * FROM totals WHERE channel=1 ORDER BY calls DESC) t),'[]'),
 'tasks',coalesce((SELECT jsonb_agg(t ORDER BY t.id DESC) FROM tasks t),'[]'),
 'signals',coalesce((SELECT jsonb_object_agg(route,to_jsonb(l)-'route') FROM live_routes l),'{}'),
 'last_error',(SELECT to_jsonb(l) FROM live_routes l WHERE status>=400 ORDER BY started DESC LIMIT 1))
