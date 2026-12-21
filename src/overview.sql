WITH tz AS (SELECT (now() AT TIME ZONE 'Asia/Shanghai')::date AS today),
daily AS (
 SELECT (started AT TIME ZONE 'Asia/Shanghai')::date AS day,
 count(*) AS calls, count(*) FILTER(WHERE status=200) AS ok,
 count(*) FILTER(WHERE status NOT IN (0,200)) AS errors,
 count(*) FILTER(WHERE status=429) AS limited,
 count(*) FILTER(WHERE streaming) AS streams,
 sum(tokens) AS tokens, sum((meter->>'input')::bigint) AS input,
 sum((meter->>'output')::bigint) AS output, sum((meter->>'cached')::bigint) AS cached,
 sum((meter->>'usd')::numeric) AS usd, sum((meter->>'credits')::numeric) AS credits,
 count(*) FILTER(WHERE status=200 AND meter->>'usd' IS NOT NULL) AS priced
 FROM requests,tz WHERE started>=((today-29)::timestamp AT TIME ZONE 'Asia/Shanghai')
 GROUP BY 1
), recent AS (
 SELECT r.*,a.provider FROM requests r LEFT JOIN accounts a ON a.id=r.account
 WHERE started>=now()-interval '24 hours'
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
 'last_error',(SELECT jsonb_build_object('id',id,'status',status,'detail',detail,'started',started,'model',model)
   FROM requests WHERE started>=now()-interval '24 hours' AND status>=400 ORDER BY started DESC LIMIT 1))
