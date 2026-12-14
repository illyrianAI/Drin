-- monthly totals per region
select region, sum(amount) as total
from sales /* only closed orders */
where status = 'closed' and amount > 100
group by region;
